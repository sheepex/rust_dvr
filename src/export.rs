use crate::{mp4, onvif, playback, video, Brand};
use jiff::{civil::DateTime, SignedDuration};
use retina::client::Credentials;
use std::{
    io::{BufWriter, ErrorKind},
    path::Path,
    time::Duration,
};
use url::Url;

pub struct Camera {
    pub filename: String,
    pub brand: Brand,
    pub channel: u32,
    pub url: Url,
    pub credentials: Credentials,
    pub interval: playback::Interval,
    pub utc: DateTime,
}

pub fn filename(equipment: &str, channel: u32, interval: playback::Interval) -> String {
    let name: String = equipment
        .chars()
        .take(40)
        .map(|c| {
            if c.is_control() || r#"<>:"/\|?*"#.contains(c) {
                '_'
            } else {
                c
            }
        })
        .collect();
    let name = name.trim_matches(['.', ' ']);
    let name = if name.is_empty() { "DVR" } else { name };
    format!(
        "{name} - câmera {channel} - {} a {}.mp4",
        interval.at(0).strftime("%Y-%m-%d %Hh%Mm%Ss"),
        interval
            .at(interval.seconds())
            .strftime("%Y-%m-%d %Hh%Mm%Ss"),
    )
}

impl Camera {
    /// A separate cache per camera survives retries and reports gaps as partial output.
    pub async fn export(
        &self,
        folder: &Path,
        mut status: impl FnMut(&str),
    ) -> Result<(String, bool), &'static str> {
        let cache = video::DiskCache::unlimited();
        let duration = self.interval.seconds() as f64;
        let mut options = video::PlaybackOptions {
            rate: 1.0,
            sessions: Default::default(),
            requested_utc: None,
            buffer: Default::default(),
            prefill_seconds: 0.0,
            hardware_decoding: false,
            onvif_range: None,
            window: None,
        };
        let mut replay_url = None;
        status("Recebendo vídeo…");
        let first_error = self
            .receive(&mut replay_url, &mut options, &cache, 0, duration as i64)
            .await
            .err();
        let mut last_error = first_error;
        // Sweep the uncovered ranges. Skip a hole after two attempts without progress.
        let mut cursor = 0.0;
        let mut incomplete = false;
        while cursor < duration {
            let (span, next) = cache.lookup(cursor);
            if let Some(span) = span {
                cursor = span.end.min(duration);
                continue;
            }
            let end = next.unwrap_or(duration).min(duration);
            let mut advanced = false;
            if last_error.is_none_or(video::retryable) {
                for attempt in 1..=2 {
                    status(if attempt == 1 {
                        "Buscando trecho faltante…"
                    } else {
                        "Tentando novamente o trecho faltante…"
                    });
                    if attempt == 2 {
                        tokio::time::sleep(Duration::from_secs(2)).await;
                    }
                    // RTSP timestamps are whole seconds on several recorders. Include a
                    // short lead-in so the recorder can supply a new keyframe at the boundary.
                    let start = (cursor.floor() as i64 - 1).max(0);
                    let result = self
                        .receive(
                            &mut replay_url,
                            &mut options,
                            &cache,
                            start,
                            end.ceil() as i64,
                        )
                        .await;
                    last_error = result.err();
                    if let Some(span) = cache.lookup(cursor).0 {
                        // A single frame at the boundary is not enough to restart this sweep.
                        if span.end >= end || span.end - cursor > 0.1 {
                            cursor = span.end.min(duration);
                            advanced = true;
                            break;
                        }
                    }
                    if last_error.is_some_and(|error| !video::retryable(error)) {
                        break;
                    }
                }
            }
            if !advanced {
                incomplete = true;
                let (span, new_next) = cache.lookup(cursor);
                cursor = span
                    .map(|span| span.end)
                    .or(new_next)
                    .unwrap_or(end)
                    .min(end);
            }
        }
        status("Finalizando MP4…");
        let result = save(folder, &self.filename, &cache, duration, incomplete);
        if result == Err(NO_VIDEO) {
            return Err(last_error.or(first_error).unwrap_or(NO_VIDEO));
        }
        result
    }

    async fn receive(
        &self,
        replay_url: &mut Option<Url>,
        options: &mut video::PlaybackOptions,
        cache: &video::DiskCache,
        start: i64,
        end: i64,
    ) -> Result<(), &'static str> {
        options.sessions = Default::default();
        let utc_start = self.utc + SignedDuration::from_secs(start);
        options.requested_utc = Some(utc_start);
        let url = if self.brand == Brand::Onvif {
            let utc_end = self.utc + SignedDuration::from_secs(end);
            options.onvif_range = Some(format!(
                "clock={}-{}",
                utc_start.strftime("%Y%m%dT%H%M%SZ"),
                utc_end.strftime("%Y%m%dT%H%M%SZ"),
            ));
            if replay_url.is_none() {
                *replay_url = Some(
                    tokio::time::timeout(
                        Duration::from_secs(20),
                        onvif::replay_url(&self.url, &self.credentials),
                    )
                    .await
                    .map_err(|_| "Tempo esgotado ao consultar reprodução ONVIF.")??,
                );
            }
            replay_url.as_ref().unwrap().clone()
        } else {
            playback::url_for_times(
                self.url.clone(),
                self.brand,
                self.channel,
                self.interval.at(start),
                self.interval.at(end),
            )?
        };
        let result = video::cache_recording(
            url,
            self.credentials.clone(),
            options,
            start as f64,
            end as f64,
            cache,
        )
        .await;
        let _ =
            tokio::time::timeout(Duration::from_secs(1), options.sessions.await_teardown()).await;
        result
    }
}

const NO_VIDEO: &str = "Nenhum trecho reproduzível foi recebido.";
const WRITE_ERROR: &str = "Não foi possível gravar o MP4 na pasta de destino.";

fn save(
    folder: &Path,
    filename: &str,
    cache: &video::DiskCache,
    end: f64,
    mut incomplete: bool,
) -> Result<(String, bool), &'static str> {
    let mut temp = tempfile::Builder::new()
        .prefix(".rustdvr-")
        .suffix(".tmp")
        .tempfile_in(folder)
        .map_err(|_| WRITE_ERROR)?;
    let mut writer =
        mp4::Writer::new(BufWriter::new(temp.as_file_mut())).map_err(|_| WRITE_ERROR)?;
    let mut cursor = 0.0;
    let mut frames = 0;
    while cursor < end {
        let (span, next) = cache.lookup(cursor);
        let Some(mut span) = span else {
            incomplete = true;
            cursor = next.unwrap_or(end);
            continue;
        };
        let cutoff = cache
            .next_overlap(cursor, span.end)
            .unwrap_or(span.end)
            .min(end);
        writer.start_segment();
        let before = frames;
        // Only the first segment may feed a keyframe before the requested interval.
        // For later spans select a decoding boundary without repeating a written sample.
        while let Some(frame) = cache
            .read(&mut span)
            .map_err(|_| "Não foi possível ler o cache da exportação.")?
        {
            if frame.elapsed >= cutoff {
                continue;
            }
            let from = if frames == 0 {
                f64::NEG_INFINITY
            } else {
                cursor - 0.001
            };
            if writer.frame(frame, from).map_err(|error| {
                if error.kind() == ErrorKind::InvalidData {
                    "Formato de vídeo inválido para MP4."
                } else {
                    WRITE_ERROR
                }
            })? {
                frames += 1;
            }
        }
        incomplete |= frames == before;
        cursor = cutoff;
    }
    if frames == 0 {
        return Err(NO_VIDEO);
    }
    writer.finish(0.0, end).map_err(|_| WRITE_ERROR)?;
    let stem = filename.strip_suffix(".mp4").unwrap_or(filename);
    let stem = if incomplete {
        format!("{stem} (parcial)")
    } else {
        stem.to_owned()
    };
    for index in 1.. {
        let name = if index == 1 {
            format!("{stem}.mp4")
        } else {
            format!("{stem} ({index}).mp4")
        };
        match temp.persist_noclobber(folder.join(&name)) {
            Ok(_) => return Ok((name, incomplete)),
            Err(error) if error.error.kind() == ErrorKind::AlreadyExists => temp = error.file,
            Err(_) => return Err(WRITE_ERROR),
        }
    }
    unreachable!()
}
