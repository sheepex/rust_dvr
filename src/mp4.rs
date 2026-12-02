//! Write a seekable, single-track MP4 while keeping only sample metadata in RAM.
use crate::video::{DecoderConfig, DemuxedFrame};
use base64::{engine::general_purpose::STANDARD, Engine as _};
use std::{
    io::{self, Seek, SeekFrom, Write},
    sync::Arc,
};

const TIMESCALE: u32 = 1_000;
const MATRIX: [u32; 9] = [0x10000, 0, 0, 0, 0x10000, 0, 0, 0, 0x40000000];

struct Description {
    codec: Arc<DecoderConfig>,
    dimensions: (u16, u16),
    entry: Vec<u8>,
}

struct Sample {
    offset: u64,
    size: u32,
    pts: i64,
    entry: u32,
    key: bool,
}

pub struct Writer<W> {
    out: W,
    mdat: u64,
    samples: Vec<Sample>,
    descriptions: Vec<Description>,
    active_entry: Option<usize>,
    segment_started: bool,
    origin: Option<f64>,
}

impl<W: Write + Seek> Writer<W> {
    pub fn new(mut out: W) -> io::Result<Self> {
        out.write_all(&atom(b"ftyp", b"isom\0\0\x02\0isomiso6mp41"))?;
        let mdat = out.stream_position()?;
        out.write_all(b"\0\0\0\x01mdat\0\0\0\0\0\0\0\0")?;
        Ok(Self {
            out,
            mdat,
            samples: Vec::new(),
            descriptions: Vec::new(),
            active_entry: None,
            segment_started: false,
            origin: None,
        })
    }

    pub fn start_segment(&mut self) {
        self.active_entry = None;
        self.segment_started = false;
    }

    pub fn frame(&mut self, frame: DemuxedFrame, from: f64) -> io::Result<bool> {
        if let Some(config) = frame.config {
            if self
                .active_entry
                .is_none_or(|i| self.descriptions[i].codec != config)
            {
                let index = match self
                    .descriptions
                    .iter()
                    .position(|entry| entry.codec == config)
                {
                    Some(i) => i,
                    None => {
                        self.descriptions.push(description(config)?);
                        self.descriptions.len() - 1
                    }
                };
                self.active_entry = Some(index);
                self.segment_started = false;
            }
        }
        let Some(entry) = self.active_entry else {
            return Ok(false);
        };
        if !self.segment_started && (!frame.keyframe || frame.elapsed < from) {
            return Ok(false);
        }
        let h264 = matches!(&*self.descriptions[entry].codec, DecoderConfig::H264(_));
        let mut nals = frame.frame.as_slice();
        let mut payload = Vec::new();
        let mut picture = false;
        while !nals.is_empty() {
            let len = nals.get(..4).ok_or_else(invalid)?;
            let end = 4_usize
                .checked_add(u32::from_be_bytes(len.try_into().unwrap()) as usize)
                .ok_or_else(invalid)?;
            let unit = nals
                .get(4..end)
                .filter(|nal| !nal.is_empty())
                .ok_or_else(invalid)?;
            let kind = if h264 {
                unit[0] & 31
            } else {
                (unit[0] >> 1) & 63
            };
            picture |= if h264 {
                (1..=5).contains(&kind)
            } else {
                kind < 32
            };
            // avc1 and hvc1 store codec parameters in the sample entry.
            if !(if h264 {
                matches!(kind, 7 | 8 | 13)
            } else {
                (32..=34).contains(&kind)
            }) {
                payload.extend_from_slice(&nals[..end]);
            }
            nals = &nals[end..];
        }
        if !picture {
            return Ok(false);
        }
        let origin = *self.origin.get_or_insert(frame.elapsed);
        self.samples.push(Sample {
            offset: self.out.stream_position()?,
            size: u32::try_from(payload.len()).map_err(|_| invalid())?,
            pts: ((frame.elapsed - origin) * f64::from(TIMESCALE)).round() as i64,
            entry: (entry + 1) as u32,
            key: frame.keyframe,
        });
        self.out.write_all(&payload)?;
        self.segment_started = true;
        Ok(true)
    }

    pub fn finish(mut self, start: f64, end: f64) -> io::Result<()> {
        let origin = self.origin.ok_or_else(invalid)?;
        let media_end = self.out.stream_position()?;
        self.out.seek(SeekFrom::Start(self.mdat + 8))?;
        self.out.write_all(&(media_end - self.mdat).to_be_bytes())?;
        self.out.seek(SeekFrom::Start(media_end))?;
        let start = ((start - origin).max(0.0) * f64::from(TIMESCALE)).round() as u32;
        let end = ((end - origin).max(0.0) * f64::from(TIMESCALE)).round() as u32;
        self.out
            .write_all(&movie(&self.samples, &self.descriptions, start, end)?)?;
        self.out.flush()
    }
}

fn invalid() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "parâmetros ou quadros de vídeo inválidos",
    )
}

fn description(codec: Arc<DecoderConfig>) -> io::Result<Description> {
    let (sample_type, config_type, extra, dimensions) = match &*codec {
        DecoderConfig::H264(avcc) => {
            let parsed = rust_h264::nal::parse_avcc_config(avcc).map_err(|_| invalid())?;
            let info = rust_h264::nal::parse_sps_info(parsed.sps_nals.first().ok_or_else(invalid)?)
                .map_err(|_| invalid())?;
            (b"avc1", b"avcC", avcc.clone(), (info.width, info.height))
        }
        DecoderConfig::H265([vps, sps, pps]) => {
            let fmtp = format!(
                "sprop-vps={};sprop-sps={};sprop-pps={}",
                STANDARD.encode(vps),
                STANDARD.encode(sps),
                STANDARD.encode(pps)
            );
            let depacketizer =
                retina::codec::Depacketizer::new("video", "h265", 90_000, None, Some(&fmtp))
                    .map_err(|_| invalid())?;
            let Some(retina::codec::ParametersRef::Video(params)) = depacketizer.parameters()
            else {
                return Err(invalid());
            };
            (
                b"hvc1",
                b"hvcC",
                params.extra_data().to_vec(),
                params.pixel_dimensions(),
            )
        }
    };
    let width = u16::try_from(dimensions.0).map_err(|_| invalid())?;
    let height = u16::try_from(dimensions.1).map_err(|_| invalid())?;
    if width == 0 || height == 0 || extra.is_empty() {
        return Err(invalid());
    }
    let mut entry = vec![0; 78];
    entry[7] = 1; // Data reference index.
    entry[24..26].copy_from_slice(&width.to_be_bytes());
    entry[26..28].copy_from_slice(&height.to_be_bytes());
    entry[28..36].copy_from_slice(&words(&[0x480000, 0x480000]));
    entry[41] = 1; // One picture per sample.
    entry[75] = 24;
    entry[76..78].fill(0xff);
    entry.extend(atom(config_type, &extra));
    Ok(Description {
        codec,
        dimensions: (width, height),
        entry: atom(sample_type, &entry),
    })
}

fn movie(
    samples: &[Sample],
    descriptions: &[Description],
    start: u32,
    end: u32,
) -> io::Result<Vec<u8>> {
    // RTP provides PTS only. Keep byte order (decode order), and use the sorted
    // presentation cadence as DTS, recording B-frame offsets in signed ctts.
    let mut decode_times: Vec<i64> = samples.iter().map(|sample| sample.pts).collect();
    decode_times.sort_unstable();
    let first = *decode_times.first().ok_or_else(invalid)?;
    for index in 1..decode_times.len() {
        decode_times[index] = decode_times[index].max(decode_times[index - 1] + 1);
    }
    let last = *decode_times.last().unwrap();
    let tail = decode_times
        .windows(2)
        .rev()
        .map(|pair| pair[1] - pair[0])
        .find(|delta| *delta <= 500)
        .unwrap_or(40);
    let media_duration = u32::try_from(last - first + tail).map_err(|_| invalid())?;
    let start = u32::try_from((i64::from(start) - first).max(0)).map_err(|_| invalid())?;
    let end = u32::try_from((i64::from(end) - first).max(0)).map_err(|_| invalid())?;
    let duration = media_duration
        .min(end)
        .checked_sub(start)
        .filter(|n| *n > 0)
        .ok_or_else(invalid)?;
    let mut mvhd = words(&[0, 0, TIMESCALE, duration, 0x10000, 0x01000000, 0, 0]);
    mvhd.extend(words(&MATRIX));
    mvhd.extend(words(&[0, 0, 0, 0, 0, 0, 2]));
    let (width, height) = descriptions[0].dimensions;
    let mut tkhd = words(&[0, 0, 1, 0, duration, 0, 0, 0, 0]);
    tkhd.extend(words(&MATRIX));
    tkhd.extend(words(&[u32::from(width) << 16, u32::from(height) << 16]));
    let edit = atom(
        b"edts",
        &full(b"elst", 0, &words(&[1, duration, start, 0x10000])),
    );
    let mdhd = full(
        b"mdhd",
        0,
        &words(&[0, 0, TIMESCALE, media_duration, 0x55c40000]),
    );
    let hdlr = full(b"hdlr", 0, b"\0\0\0\0vide\0\0\0\0\0\0\0\0\0\0\0\0Video\0");
    let vmhd = full(b"vmhd", 1, &[0; 8]);
    let dref = full(b"dref", 0, &[words(&[1]), full(b"url ", 1, &[])].concat());
    let stbl = sample_table(samples, descriptions, &decode_times, tail);
    let minf = atom(b"minf", &[vmhd, atom(b"dinf", &dref), stbl].concat());
    let mdia = atom(b"mdia", &[mdhd, hdlr, minf].concat());
    let track = atom(b"trak", &[full(b"tkhd", 7, &tkhd), edit, mdia].concat());
    Ok(atom(b"moov", &[full(b"mvhd", 0, &mvhd), track].concat()))
}

fn sample_table(
    samples: &[Sample],
    descriptions: &[Description],
    times: &[i64],
    tail: i64,
) -> Vec<u8> {
    let mut stsd = words(&[descriptions.len() as u32]);
    for desc in descriptions {
        stsd.extend_from_slice(&desc.entry);
    }
    let stts = runs(
        times
            .windows(2)
            .map(|pair| (pair[1] - pair[0]) as u32)
            .chain([tail as u32]),
    );
    let ctts = runs(
        samples
            .iter()
            .zip(times)
            .map(|(sample, dts)| (sample.pts - dts) as i32 as u32),
    );
    let mut stsc = Vec::new();
    let mut stss = Vec::new();
    let mut stsz = words(&[0, samples.len() as u32]);
    let mut co64 = words(&[samples.len() as u32]);
    let mut entry = 0;
    for (index, sample) in samples.iter().enumerate() {
        let index = index as u32 + 1;
        if entry != sample.entry {
            entry = sample.entry;
            stsc.extend([index, 1, entry]);
        }
        if sample.key {
            stss.push(index);
        }
        stsz.extend(sample.size.to_be_bytes());
        co64.extend(sample.offset.to_be_bytes());
    }
    let counted = |entries: &[u32], stride: usize| {
        [words(&[(entries.len() / stride) as u32]), words(entries)].concat()
    };
    atom(
        b"stbl",
        &[
            full(b"stsd", 0, &stsd),
            full(b"stts", 0, &counted(&stts, 2)),
            full(b"ctts", 1 << 24, &counted(&ctts, 2)),
            full(b"stsc", 0, &counted(&stsc, 3)),
            full(b"stsz", 0, &stsz),
            full(b"co64", 0, &co64),
            full(b"stss", 0, &counted(&stss, 1)),
        ]
        .concat(),
    )
}

fn runs(values: impl Iterator<Item = u32>) -> Vec<u32> {
    let mut out = Vec::<u32>::new();
    for value in values {
        let len = out.len();
        if out.last() == Some(&value) {
            out[len - 2] += 1;
        } else {
            out.extend([1, value]);
        }
    }
    out
}

fn words(values: &[u32]) -> Vec<u8> {
    values
        .iter()
        .flat_map(|value| value.to_be_bytes())
        .collect()
}

fn full(kind: &[u8; 4], flags: u32, payload: &[u8]) -> Vec<u8> {
    atom(kind, &[&flags.to_be_bytes(), payload].concat())
}

fn atom(kind: &[u8; 4], payload: &[u8]) -> Vec<u8> {
    [&((payload.len() + 8) as u32).to_be_bytes(), kind, payload].concat()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn hevc_track_uses_hvc1_and_a_seekable_sample_table() {
        let params = [
            "QAEMAf//AWAAAAMAsAAAAwAAAwBarAwAAAMABAAAAwAyqA==",
            "QgEBAWAAAAMAsAAAAwAAAwBaoAWCAeFja5JFL83BQYFBAAADAAEAAAMADKE=",
            "RAHA8saNA7NA",
        ]
        .map(|s| STANDARD.decode(s).unwrap());
        let mut out = Cursor::new(Vec::new());
        let mut writer = Writer::new(&mut out).unwrap();
        assert!(writer
            .frame(
                DemuxedFrame {
                    elapsed: 0.0,
                    frame: vec![0, 0, 0, 3, 0x26, 1, 0x80],
                    config: Some(Arc::new(DecoderConfig::H265(params))),
                    keyframe: true,
                    intact: true,
                },
                0.0
            )
            .unwrap());
        writer.finish(0.0, 0.1).unwrap();
        for kind in [b"hvc1", b"hvcC", b"co64"] {
            assert!(out.get_ref().windows(4).any(|bytes| bytes == kind));
        }
    }
}
