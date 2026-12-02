use super::{DecoderConfig, DemuxedFrame, ENCODED_BYTES};
use std::{
    fs::File,
    io::{self, Read, Seek, SeekFrom, Write},
    sync::{Arc, Mutex},
};

/// Positions in the index are seconds on the camera's recording clock.
pub const EPSILON: f64 = 0.001;
const MAX_FRAME_GAP: f64 = 1.0;

pub struct DiskCache(Mutex<Cache>);

struct Cache {
    limit: u64,
    len: u64,
    file: Option<File>,
    runs: Vec<Run>,
    generation: u64,
    unavailable: bool,
}

struct Run {
    start: f64,
    end: f64,
    last_frame: f64,
    end_byte: u64,
    h264: bool,
    keyframes: Vec<(f64, u64)>,
    valid: bool,
}

#[derive(Clone)]
pub(crate) struct CachedSpan {
    pub end: f64,
    pub h264: bool,
    next_byte: u64,
    end_byte: u64,
    first: bool,
    run: usize,
}

pub(super) struct CacheWriter<'a> {
    cache: &'a DiskCache,
    generation: u64,
    run: Option<usize>,
    config: Option<Arc<DecoderConfig>>,
}

impl DiskCache {
    pub fn new(mb: u32) -> Self {
        Self::with_limit(u64::from(mb) * 1_000_000)
    }

    pub fn unlimited() -> Self {
        Self::with_limit(u64::MAX)
    }

    fn with_limit(limit: u64) -> Self {
        Self(Mutex::new(Cache {
            limit,
            len: 0,
            file: None,
            runs: Vec::new(),
            generation: 0,
            unavailable: false,
        }))
    }

    pub fn set_limit(&self, mb: u32) {
        self.0.lock().unwrap().limit = u64::from(mb) * 1_000_000;
    }

    pub(super) fn writer(&self) -> CacheWriter<'_> {
        let mut cache = self.0.lock().unwrap();
        cache.generation += 1;
        CacheWriter {
            cache: self,
            generation: cache.generation,
            run: None,
            config: None,
        }
    }

    /// Find playable coverage at `at`, or the first saved keyframe after it.
    pub(crate) fn lookup(&self, at: f64) -> (Option<CachedSpan>, Option<f64>) {
        let cache = self.0.lock().unwrap();
        let mut span = None::<CachedSpan>;
        let mut next = None::<f64>;
        for (run_index, run) in cache.runs.iter().enumerate().filter(|(_, run)| run.valid) {
            if run.start > at + EPSILON {
                next = Some(next.map_or(run.start, |old| old.min(run.start)));
            } else if run.end > at && span.as_ref().is_none_or(|old| old.end <= run.end) {
                let index = run
                    .keyframes
                    .partition_point(|(time, _)| *time <= at + EPSILON);
                span = Some(CachedSpan {
                    end: run.end,
                    h264: run.h264,
                    next_byte: run.keyframes[index - 1].1,
                    end_byte: run.end_byte,
                    first: true,
                    run: run_index,
                });
            }
        }
        (span, next)
    }

    pub fn confirm_end(&self, last_frame: f64, end: f64) {
        if end - last_frame > 0.5 {
            return;
        }
        let mut cache = self.0.lock().unwrap();
        if let Some(run) = cache
            .runs
            .iter_mut()
            .rev()
            .find(|run| run.valid && (run.last_frame - last_frame).abs() < EPSILON)
        {
            run.end = run.end.max(end);
        }
    }

    /// Switch to a restarted run at its keyframe rather than repeating the preroll.
    pub(crate) fn next_overlap(&self, after: f64, end: f64) -> Option<f64> {
        self.0
            .lock()
            .unwrap()
            .runs
            .iter()
            .filter(|run| {
                run.valid && run.start > after + EPSILON && run.start < end && run.end > end
            })
            .map(|run| run.start)
            .min_by(f64::total_cmp)
    }

    pub(super) fn invalidate(&self, span: &CachedSpan) {
        self.0.lock().unwrap().runs[span.run].valid = false;
    }

    pub(crate) fn read(&self, span: &mut CachedSpan) -> io::Result<Option<DemuxedFrame>> {
        if span.next_byte == span.end_byte {
            return Ok(None);
        }
        let mut cache = self.0.lock().unwrap();
        let file = cache.file.as_mut().ok_or(io::ErrorKind::NotFound)?;
        file.seek(SeekFrom::Start(span.next_byte))?;
        let mut header = [0; 25];
        file.read_exact(&mut header)?;
        let time = f64::from_le_bytes(header[..8].try_into().unwrap());
        let changed = header[8] & 1 != 0;
        let sizes: [usize; 4] = std::array::from_fn(|index| {
            let offset = 9 + index * 4;
            u32::from_le_bytes(header[offset..offset + 4].try_into().unwrap()) as usize
        });
        let size = sizes
            .iter()
            .try_fold(0_usize, |sum, &size| sum.checked_add(size))
            .ok_or(io::ErrorKind::InvalidData)?;
        let next_byte = span.next_byte + header.len() as u64 + size as u64;
        if size > ENCODED_BYTES || next_byte > span.end_byte {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let config_size = sizes[..3].iter().sum::<usize>();
        let config = if config_size == 0 {
            None
        } else if changed || span.first {
            let mut parts = sizes[..3].iter().map(|size| {
                let mut data = vec![0; *size];
                file.read_exact(&mut data)?;
                Ok::<_, io::Error>(data)
            });
            let first = parts.next().unwrap()?;
            if span.h264 {
                Some(Arc::new(DecoderConfig::H264(first)))
            } else {
                Some(Arc::new(DecoderConfig::H265([
                    first,
                    parts.next().unwrap()?,
                    parts.next().unwrap()?,
                ])))
            }
        } else {
            file.seek(SeekFrom::Current(config_size as i64))?;
            None
        };
        let mut frame = vec![0; sizes[3]];
        file.read_exact(&mut frame)?;
        span.next_byte = next_byte;
        span.first = false;
        Ok(Some(DemuxedFrame {
            elapsed: time,
            frame,
            config,
            keyframe: header[8] & 2 != 0,
            intact: true,
        }))
    }
}

impl CacheWriter<'_> {
    pub(super) fn store(&mut self, frame: &DemuxedFrame, absolute: f64, h264: bool) {
        let _ = self.try_store(frame, absolute, h264);
    }

    pub(super) fn try_store(
        &mut self,
        frame: &DemuxedFrame,
        absolute: f64,
        h264: bool,
    ) -> io::Result<()> {
        if let Some(config) = &frame.config {
            self.config = Some(config.clone());
        }
        if !frame.intact || !absolute.is_finite() {
            self.run = None;
            return Ok(());
        }
        let mut cache = self.cache.0.lock().unwrap();
        if cache.generation != self.generation {
            return Ok(());
        }
        if cache.unavailable {
            return Err(io::ErrorKind::NotFound.into());
        }
        if self.run.is_some_and(|index| {
            let run = &cache.runs[index];
            !run.valid || (absolute - run.last_frame).abs() > MAX_FRAME_GAP
        }) {
            self.run = None;
        }
        if self.run.is_none() && !frame.keyframe {
            return Ok(());
        }
        let config = frame
            .config
            .as_deref()
            .or_else(|| frame.keyframe.then(|| self.config.as_deref()).flatten());
        let parts = match config {
            Some(DecoderConfig::H264(data)) => [data.as_slice(), &[], &[]],
            Some(DecoderConfig::H265([vps, sps, pps])) => {
                [vps.as_slice(), sps.as_slice(), pps.as_slice()]
            }
            None => [&[][..]; 3],
        };
        let mut header = [0; 25];
        header[..8].copy_from_slice(&absolute.to_le_bytes());
        header[8] = u8::from(frame.config.is_some()) | (u8::from(frame.keyframe) << 1);
        let data = [parts[0], parts[1], parts[2], &frame.frame];
        let size = data.iter().map(|part| part.len()).sum::<usize>();
        let start_byte = cache.len;
        let end_byte = start_byte + header.len() as u64 + size as u64;
        if end_byte > cache.limit || size > ENCODED_BYTES {
            self.run = None;
            return Ok(());
        }
        if cache.file.is_none() {
            match open_cache_file() {
                Ok(file) => cache.file = Some(file),
                Err(error) => {
                    cache.unavailable = true;
                    return Err(error);
                }
            }
        }
        let result = write_record(cache.file.as_mut().unwrap(), start_byte, &header, data);
        if let Err(error) = result {
            self.run = None;
            return Err(error);
        }
        cache.len = end_byte;
        let index = *self.run.get_or_insert_with(|| {
            cache.runs.push(Run {
                start: absolute,
                end: absolute + EPSILON,
                last_frame: absolute,
                end_byte,
                h264,
                keyframes: Vec::new(),
                valid: true,
            });
            cache.runs.len() - 1
        });
        let run = &mut cache.runs[index];
        run.last_frame = run.last_frame.max(absolute);
        run.end = run.end.max(run.last_frame + EPSILON);
        run.end_byte = end_byte;
        if frame.keyframe
            && run
                .keyframes
                .last()
                .is_none_or(|(time, _)| absolute > *time)
        {
            run.keyframes.push((absolute, start_byte));
        }
        Ok(())
    }
}

fn open_cache_file() -> io::Result<File> {
    let dirs = directories::ProjectDirs::from("br", "RustDVR", "RustDVR")
        .ok_or(io::ErrorKind::NotFound)?;
    let path = dirs.cache_dir().join("playback");
    std::fs::create_dir_all(&path)?;
    // The OS removes the anonymous file when its last handle closes, even after a crash.
    tempfile::tempfile_in(path)
}

fn write_record(
    file: &mut File,
    start: u64,
    header: &[u8; 25],
    data: [&[u8]; 4],
) -> io::Result<()> {
    let mut header = *header;
    for (index, part) in data.iter().enumerate() {
        let offset = 9 + index * 4;
        header[offset..offset + 4].copy_from_slice(&(part.len() as u32).to_le_bytes());
    }
    file.seek(SeekFrom::Start(start))?;
    let result = file
        .write_all(&header)
        .and_then(|()| data.into_iter().try_for_each(|part| file.write_all(part)));
    if result.is_err() {
        let _ = file.set_len(start);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(size: usize, keyframe: bool, intact: bool) -> DemuxedFrame {
        DemuxedFrame {
            elapsed: 0.0,
            frame: vec![42; size],
            config: None,
            keyframe,
            intact,
        }
    }

    #[test]
    fn lowering_the_limit_preserves_the_cache_and_increasing_it_resumes_at_a_keyframe() {
        let cache = DiskCache::new(1);
        cache.0.lock().unwrap().file = Some(tempfile::tempfile().unwrap());
        let mut writer = cache.writer();
        writer.store(&frame(650_000, true, true), 12.0, true);
        writer.store(&frame(400_000, false, true), 12.25, true);
        assert!(cache.lookup(12.25).0.is_none());

        cache.set_limit(2);
        writer.store(&frame(400_000, false, true), 12.5, true);
        assert!(cache.lookup(12.5).0.is_none());
        writer.store(&frame(400_000, true, true), 13.0, true);
        cache.set_limit(1);
        writer.store(&frame(100, true, true), 14.0, true);
        assert!(cache.lookup(14.0).0.is_none());
        let mut span = cache.lookup(13.0).0.unwrap();
        assert_eq!(
            cache.read(&mut span).unwrap().unwrap().frame,
            vec![42; 400_000]
        );
        assert!(cache.lookup(12.0).0.is_some());
    }

    #[test]
    fn a_damaged_frame_does_not_mark_the_missing_interval_as_cached() {
        let cache = DiskCache::new(1);
        cache.0.lock().unwrap().file = Some(tempfile::tempfile().unwrap());
        let mut writer = cache.writer();
        writer.store(&frame(100, true, true), 12.0, true);
        writer.store(&frame(100, false, false), 12.25, true);
        writer.store(&frame(100, false, true), 12.5, true);
        writer.store(&frame(100, true, true), 13.0, true);
        let (span, next) = cache.lookup(12.25);
        assert!(span.is_none());
        assert_eq!(next, Some(13.0));
        assert!(cache.lookup(12.0).0.is_some());
    }
}
