use super::*;
use std::{
    io::{BufRead, BufReader, Write},
    net::{TcpListener, TcpStream},
    sync::{atomic::AtomicU64, Arc},
    time::Duration,
};

#[tokio::test]
async fn playback_reuses_cached_video_and_requests_only_the_missing_interval() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("rtsp://{}", listener.local_addr().unwrap())
        .parse()
        .unwrap();
    let server = thread::spawn(move || {
        for (start, end) in [(0, 2), (4, 6), (2, 4)] {
            let (socket, _) = listener.accept().unwrap();
            serve_recording(socket, start, end, None);
        }
    });
    let cache = Arc::new(video::DiskCache::new(1));
    let credentials = retina::client::Credentials {
        username: "viewer".into(),
        password: "test".into(),
    };
    let (frames, _rx) = mpsc::sync_channel(1);
    let (errors, _rx_errors) = mpsc::channel();
    let ctx = egui::Context::default();

    // Build two cached ranges, bridge the hole, then replay the whole range with the DVR gone.
    for (start, end, hardware_decoding) in
        [(0, 2, false), (4, 6, false), (0, 6, true), (0, 6, true)]
    {
        let interval = playback::Interval::new(
            &format!("2026-01-01 00:00:{start:02}"),
            &format!("2026-01-01 00:00:{end:02}"),
        )
        .unwrap();
        let source = PlaybackSource {
            request: PlaybackRequest {
                progress: playback::Progress::new(interval, 0, playback::Speed::Normal),
                requested_utc: None,
                prefill_seconds: 0.5,
                hardware_decoding,
            },
            brand: Brand::Intelbras,
            channel: 1,
            cache: cache.clone(),
        };
        let options = video::PlaybackOptions {
            rate: 1.0,
            sessions: Default::default(),
            requested_utc: None,
            buffer: Default::default(),
            prefill_seconds: 0.5,
            hardware_decoding,
            onvif_range: None,
            window: None,
        };
        let head = AtomicU64::new(0);
        let mut displayed = Vec::new();
        let mut clock = tokio::time::interval(Duration::from_millis(5));
        let result = source.run(&url, &credentials, &frames, &errors, &ctx, &head, &options);
        tokio::pin!(result);
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                tokio::select! {
                    result = &mut result => {
                        result.unwrap();
                        break;
                    }
                    _ = clock.tick() => {
                        if let (Some(frame), _) = options.buffer.take_due(f64::INFINITY) {
                            displayed.push(frame.recording_elapsed.unwrap());
                        }
                    }
                }
            }
        })
        .await
        .expect("reprodução não deve tentar baixar um trecho já salvo");
        if let (Some(frame), _) = options.buffer.take_due(f64::INFINITY) {
            displayed.push(frame.recording_elapsed.unwrap());
        }
        assert!(
            displayed
                .iter()
                .any(|&time| time >= f64::from(end - start) - 0.5),
            "{displayed:?}"
        );
    }
    server.join().unwrap();
}

#[tokio::test]
async fn export_resumes_an_interrupted_camera_and_writes_the_full_mp4_without_overwriting() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let camera = mock_export_camera(&listener);
    let server = thread::spawn(move || {
        let (socket, _) = listener.accept().unwrap();
        serve_recording(socket, 0, 6, Some(5));
        let (socket, _) = listener.accept().unwrap();
        serve_recording(socket, 2, 6, None);
    });
    let folder = tempfile::tempdir().unwrap();
    let existing = folder.path().join(&camera.filename);
    std::fs::write(&existing, b"anterior").unwrap();
    let mut phases = Vec::new();
    let (name, partial) = tokio::time::timeout(
        Duration::from_secs(6),
        camera.export(folder.path(), |phase| {
            phases.push(phase.to_owned());
        }),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(!partial);
    assert!(name.ends_with(" (2).mp4"), "{name}");
    assert_eq!(std::fs::read(existing).unwrap(), b"anterior");
    assert!(phases.iter().any(|phase| phase.starts_with("Buscando")));
    let mp4 = std::fs::read(folder.path().join(name)).unwrap();
    assert_eq!(&mp4[4..8], b"ftyp");
    let find = |kind: &[u8]| mp4.windows(4).position(|bytes| bytes == kind).unwrap();
    assert!(find(b"mdat") < find(b"moov"));
    assert!(find(b"avcC") > find(b"moov"));
    let count = find(b"stsz") + 12;
    assert_eq!(
        u32::from_be_bytes(mp4[count..count + 4].try_into().unwrap()),
        12
    );
    let duration = find(b"mvhd") + 20;
    assert_eq!(
        u32::from_be_bytes(mp4[duration..duration + 4].try_into().unwrap()),
        6_000
    );
    server.join().unwrap();
}

#[tokio::test]
async fn export_marks_the_mp4_partial_when_the_remaining_recording_is_unavailable() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let camera = mock_export_camera(&listener);
    let server = thread::spawn(move || {
        let (socket, _) = listener.accept().unwrap();
        serve_recording(socket, 0, 6, Some(5));
        let (socket, _) = listener.accept().unwrap();
        let mut socket = BufReader::new(socket);
        let mut line = String::new();
        socket.read_line(&mut line).unwrap();
        assert!(line.contains("starttime=2026_01_01_00_00_02"), "{line}");
        let mut cseq = None;
        loop {
            line.clear();
            assert!(socket.read_line(&mut line).unwrap() > 0);
            if line == "\r\n" {
                break;
            }
            if let Some((key, value)) = line.split_once(':') {
                if key.eq_ignore_ascii_case("cseq") {
                    cseq = Some(value.trim().to_owned());
                }
            }
        }
        write!(
            socket.get_mut(),
            "RTSP/1.0 404 Not Found\r\nCSeq: {}\r\n\r\n",
            cseq.unwrap()
        )
        .unwrap();
    });
    let folder = tempfile::tempdir().unwrap();
    let (name, partial) =
        tokio::time::timeout(Duration::from_secs(6), camera.export(folder.path(), |_| {}))
            .await
            .unwrap()
            .unwrap();
    assert!(partial);
    assert!(name.ends_with(" (parcial).mp4"), "{name}");
    assert!(folder.path().join(name).is_file());
    server.join().unwrap();
}

fn mock_export_camera(listener: &TcpListener) -> export::Camera {
    let interval = playback::Interval::new("2026-01-01 00:00:00", "2026-01-01 00:00:06").unwrap();
    export::Camera {
        filename: export::filename("DVR/Loja", 1, interval),
        brand: Brand::Intelbras,
        channel: 1,
        url: format!("rtsp://{}", listener.local_addr().unwrap())
            .parse()
            .unwrap(),
        credentials: retina::client::Credentials {
            username: "viewer".into(),
            password: "test".into(),
        },
        interval,
        utc: interval.at(0),
    }
}

fn serve_recording(socket: TcpStream, start: u32, end: u32, interrupt_after: Option<u32>) {
    socket
        .set_read_timeout(Some(Duration::from_secs(3)))
        .unwrap();
    let mut socket = BufReader::new(socket);
    for method in ["DESCRIBE", "SETUP", "PLAY", "TEARDOWN"] {
        let mut line = String::new();
        // A recorder may lose the connection before receiving TEARDOWN.
        if socket.read_line(&mut line).unwrap() == 0 && method == "TEARDOWN" {
            break;
        }
        assert!(line.starts_with(&format!("{method} ")), "{line}");
        if method == "DESCRIBE" {
            assert!(
                line.contains(&format!("starttime=2026_01_01_00_00_{start:02}")),
                "{line}"
            );
            assert!(
                line.contains(&format!("endtime=2026_01_01_00_00_{end:02}")),
                "{line}"
            );
        }
        let mut cseq = None;
        loop {
            line.clear();
            assert!(socket.read_line(&mut line).unwrap() > 0);
            if line == "\r\n" {
                break;
            }
            if let Some((key, value)) = line.split_once(':') {
                if key.eq_ignore_ascii_case("cseq") {
                    cseq = Some(value.trim().to_owned());
                }
            }
        }
        let response = match method {
            "DESCRIBE" => {
                let sdp = concat!(
                    "v=0\r\no=- 0 0 IN IP4 127.0.0.1\r\ns=Test\r\nt=0 0\r\na=control:*\r\n",
                    "m=video 0 RTP/AVP 96\r\na=rtpmap:96 H264/90000\r\n",
                    "a=fmtp:96 packetization-mode=1\r\na=control:track1\r\n",
                );
                format!(
                    "Content-Type: application/sdp\r\nContent-Length: {}\r\n\r\n{sdp}",
                    sdp.len()
                )
            }
            "SETUP" => {
                "Session: cache-test\r\nTransport: RTP/AVP/TCP;unicast;interleaved=0-1\r\n\r\n"
                    .into()
            }
            _ => "Session: cache-test\r\n\r\n".into(),
        };
        write!(
            socket.get_mut(),
            "RTSP/1.0 200 OK\r\nCSeq: {}\r\n{response}",
            cseq.unwrap()
        )
        .unwrap();
        if method == "PLAY" {
            if let Some(frames) = interrupt_after {
                send_h264_frames(socket.get_mut(), frames);
                return;
            }
            send_h264_frames(socket.get_mut(), (end - start) * 2);
        }
    }
}

fn send_h264_frames(socket: &mut TcpStream, frames: u32) {
    // Baseline SPS/PPS and an IDR containing one 16×16 I_PCM macroblock.
    let mut idr = vec![101, 184, 64, 160, 208];
    idr.extend([16; 256]);
    idr.extend([128; 129]);
    let mut payload = vec![0x78]; // STAP-A with SPS, PPS, and IDR.
    for nal in [
        &[103, 66, 192, 10, 244, 242][..],
        &[104, 206, 60, 128],
        &idr,
    ] {
        payload.extend_from_slice(&(nal.len() as u16).to_be_bytes());
        payload.extend_from_slice(nal);
    }
    for frame in 0..frames + 2 {
        let mut packet = vec![b'$', 0];
        packet.extend_from_slice(&((12 + payload.len()) as u16).to_be_bytes());
        packet.extend_from_slice(&[0x80, 0xe0]);
        packet.extend_from_slice(&(frame as u16 + 1).to_be_bytes());
        packet.extend_from_slice(&(frame * 45_000).to_be_bytes());
        packet.extend_from_slice(&1_u32.to_be_bytes());
        packet.extend_from_slice(&payload);
        socket.write_all(&packet).unwrap();
    }
}
