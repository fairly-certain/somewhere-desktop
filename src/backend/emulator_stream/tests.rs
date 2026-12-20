use super::*;
use crate::emulator_stream::wire::Codec;
use crate::screen_input::local_to_stream_norm;
use std::net::{Ipv4Addr, TcpListener};

pub(super) fn packet(kind: u8, payload: &[u8]) -> Vec<u8> {
    let mut bytes = vec![kind];
    bytes.extend(0x1020304050607080_u64.to_be_bytes());
    bytes.extend((payload.len() as u32).to_be_bytes());
    bytes.extend(payload);
    bytes
}

pub(super) fn sockets(mode: Mode) -> (TcpStream, TcpStream, Request) {
    let mut r = AppState::scene_machines_mobile_embedded()
        .embedded_emulator
        .unwrap()
        .request;
    r.mode = mode;
    r.target.boot = "é".into();
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
    let (server, _) = listener.accept().unwrap();
    server
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    (client, server, r)
}

pub(super) fn pair(mode: Mode, status: u8, grant: u8) -> (TcpStream, TcpStream, Request) {
    let (client, mut server, r) = sockets(mode);
    let mut reply = *b"SWEM\x01\0\0\x02\x04\x38\x07\x80";
    reply[5] = status;
    reply[6] = grant;
    server.write_all(&reply).unwrap();
    (client, server, r)
}

#[test]
fn view_only_receives_config_and_frames_and_never_writes_controls() {
    let (socket, mut bridge, r) = pair(Mode::ViewOnly, 0, 0);
    let (mut c, tx) = Connection::open(socket, true, &r).unwrap();
    assert_eq!(
        c.grant,
        wire::Grant {
            mode: Mode::ViewOnly,
            codec: Codec::H265,
            width: 1080,
            height: 1920
        }
    );
    let config = b"\0\0\0\x01\x40\x01";
    let video = b"\0\0\x01\x26\x01";
    bridge.write_all(&packet(1, config)).unwrap();
    bridge.write_all(&packet(2, video)).unwrap();
    bridge.write_all(&packet(3, video)).unwrap();
    bridge
        .write_all(&packet(
            4,
            br#"{"controller":"human","width":1920,"height":1080}"#,
        ))
        .unwrap();
    bridge.write_all(&packet(5, &[])).unwrap();
    tx.send(Control::Key { up: false, code: 4 }).unwrap();
    assert_eq!(
        c.next(&r, || Ok(())).unwrap(),
        Frame::Config(config.to_vec())
    );
    for key in [true, false] {
        assert_eq!(
            c.next(&r, || Ok(())).unwrap(),
            Frame::Video {
                key,
                pts_us: 0x1020304050607080,
                data: video.to_vec()
            }
        );
    }
    assert!(matches!(c.next(&r, || Ok(())).unwrap(), Frame::State(_)));
    tx.send(Control::Release).unwrap();
    assert_eq!(c.next(&r, || Ok(())).unwrap(), Frame::Heartbeat);
    assert_eq!(c.grant.mode, Mode::ViewOnly);
    drop(c);
    let mut received = Vec::new();
    bridge.read_to_end(&mut received).unwrap();
    assert_eq!(received, b"SWEM\x01\0\0\x02\xc3\xa9");
}

#[test]
fn interactive_writes_normalised_input_and_release_blocks_queued_controls() {
    let (socket, mut bridge, r) = pair(Mode::Interactive, 0, 1);
    let (mut c, tx) = Connection::open(socket, true, &r).unwrap();
    let (_, _, x, y) = local_to_stream_norm(100.0, 300.0, 200.0, 400.0, 1080, 2160).unwrap();
    tx.send(Control::Touch { action: 0, x, y }).unwrap();
    tx.send(Control::Key {
        up: false,
        code: 66,
    })
    .unwrap();
    tx.send(Control::Key { up: true, code: 66 }).unwrap();
    tx.send(Control::Text("é".into())).unwrap();
    tx.send(Control::Release).unwrap();
    tx.send(Control::Touch { action: 1, x, y }).unwrap();
    bridge.write_all(&packet(5, &[])).unwrap();
    assert_eq!(c.next(&r, || Ok(())).unwrap(), Frame::Heartbeat);
    assert_eq!(c.grant.mode, Mode::ViewOnly);
    drop(c);
    let mut received = Vec::new();
    bridge.read_to_end(&mut received).unwrap();
    let mut expected = b"SWEM\x01\x01\0\x02\xc3\xa9".to_vec();
    expected.extend([
        0x10, 0, 0x80, 0, 0xbf, 0xff, 0x11, 0, 0, 0, 0, 66, 0x11, 1, 0, 0, 0, 66, 0x12, 0, 2, 0xc3,
        0xa9, 0x13,
    ]);
    assert_eq!(received, expected);
}

#[test]
fn refusal_or_unexpected_upgrade_fails_closed() {
    for (status, mode, message) in [
        (1, 0, "BootMismatch"),
        (2, 0, "InputRefused"),
        (3, 0, "Busy"),
        (4, 0, "Unavailable"),
        (0, 1, "upgrade"),
        (0, 2, "mode"),
        (5, 0, "status"),
    ] {
        let (socket, mut bridge, r) = pair(Mode::ViewOnly, status, mode);
        let err = Connection::open(socket, true, &r).err().unwrap();
        assert!(err.to_string().contains(message));
        let mut bytes = Vec::new();
        bridge.read_to_end(&mut bytes).unwrap();
        assert_eq!(bytes.len(), 10);
    }
    let (socket, _bridge, mut r) = pair(Mode::Interactive, 0, 0);
    r.target.boot = "A".repeat(129);
    assert!(Connection::open(socket, true, &r).is_err());
}

#[test]
fn malformed_frames_rejected_before_decode_or_oversized_read() {
    let mut large = packet(1, &[]);
    large[9..].copy_from_slice(&4_194_305u32.to_be_bytes());
    for bytes in [
        large,
        packet(0, &[]),
        packet(5, b"x"),
        packet(1, &[]),
        packet(2, b"no start code"),
        packet(4, b"{}"),
        packet(4, br#"{"controller":"agent","width":0,"height":1}"#),
        packet(4, br#"{"controller":"admin","width":1,"height":1}"#),
        packet(
            4,
            br#"{"controller":"agent","width":1,"height":1,"mode":1}"#,
        ),
    ] {
        assert_eq!(
            wire::read_frame(&mut bytes.as_slice()).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
    }
    let mut sink = Vec::new();
    let mut mode = Mode::Interactive;
    assert!(wire::send(&mut sink, &mut mode, Control::Text("é".repeat(513))).is_err());
    assert!(
        wire::send(
            &mut sink,
            &mut mode,
            Control::Touch {
                action: 3,
                x: 0,
                y: 0
            }
        )
        .is_err()
    );
    assert!(sink.is_empty());
}

#[test]
fn revoked_grants_never_reactivate_from_controller_updates() {
    let (socket, mut bridge, r) = pair(Mode::Interactive, 0, 1);
    let (mut client, tx) = Connection::open(socket, true, &r).unwrap();
    for controller in ["agent", "human"] {
        let json = format!(r#"{{"controller":"{controller}","width":1080,"height":1920}}"#);
        bridge.write_all(&packet(4, json.as_bytes())).unwrap();
        assert!(matches!(
            client.next(&r, || Ok(())).unwrap(),
            Frame::State(_)
        ));
        assert_eq!(client.grant.mode, Mode::ViewOnly);
        tx.send(Control::Key { up: false, code: 4 }).unwrap();
    }
    bridge.write_all(&packet(5, &[])).unwrap();
    assert_eq!(client.next(&r, || Ok(())).unwrap(), Frame::Heartbeat);
    drop(client);
    let mut bytes = Vec::new();
    bridge.read_to_end(&mut bytes).unwrap();
    assert_eq!(bytes.len(), 10);
}

#[test]
fn stalled_partial_packet_does_not_block_control_or_close() {
    let (socket, mut bridge, r) = pair(Mode::Interactive, 0, 1);
    let (mut client, tx) = Connection::open(socket, true, &r).unwrap();
    bridge.write_all(&[2, 0, 0]).unwrap();
    let mut ticks = 0;
    let started_us = now_monotonic_us();
    let err = client
        .next(&r, || {
            ticks += 1;
            if ticks == 3 {
                tx.send(Control::Release).unwrap();
                r.wake();
            }
            if ticks == 4 {
                r.cancel();
            }
            Ok(())
        })
        .unwrap_err();
    let elapsed_us = now_monotonic_us().saturating_sub(started_us);
    assert!(err.to_string().contains("closed"));
    assert!(
        elapsed_us < 50_000,
        "partial packet wake took {elapsed_us}us"
    );
    drop(client);
    let mut bytes = Vec::new();
    bridge.read_to_end(&mut bytes).unwrap();
    assert_eq!(&bytes[10..], &[0x13]);
}

#[cfg(unix)]
#[test]
#[expect(
    clippy::disallowed_methods,
    reason = "measures real OS poll(2) idle wakeups over a 200ms wall-clock window"
)]
fn idle_stream_does_not_spin_and_stop_wakes_immediately() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let (socket, _bridge, r) = pair(Mode::ViewOnly, 0, 0);
    let (mut client, _tx) = Connection::open(socket, true, &r).unwrap();
    let ticks = Arc::new(AtomicUsize::new(0));
    let reader_ticks = Arc::clone(&ticks);
    let wakes_before = r.wake_handle.poll_wakes();

    std::thread::scope(|scope| {
        let reader = scope.spawn(|| {
            client.next(&r, || {
                reader_ticks.fetch_add(1, Ordering::Relaxed);
                Ok(())
            })
        });

        std::thread::sleep(Duration::from_millis(200));
        let idle_wakes = r.wake_handle.poll_wakes() - wakes_before;
        let idle_ticks = ticks.load(Ordering::Relaxed);
        assert!(
            idle_wakes <= 1,
            "expected 0 (or <=1) idle poll wakeups in 200ms, got {idle_wakes}"
        );
        assert_eq!(
            idle_ticks, 1,
            "expected exactly 1 initial tick before blocking, got {idle_ticks}"
        );

        let stop_started_us = now_monotonic_us();
        r.cancel();
        let err = reader.join().unwrap().unwrap_err();
        let stop_latency_us = now_monotonic_us().saturating_sub(stop_started_us);
        assert!(err.to_string().contains("closed"), "{err}");
        assert!(
            stop_latency_us < 50_000,
            "stop latency {stop_latency_us}us exceeded 50ms"
        );
        let total_wakes = r.wake_handle.poll_wakes() - wakes_before;
        assert_eq!(
            total_wakes, 1,
            "expected exactly 1 wakeup (for stop), got {total_wakes}"
        );
    });
}

#[cfg(unix)]
#[test]
#[expect(
    clippy::disallowed_methods,
    reason = "waits briefly so the reader blocks in poll(2) before sending Control::Release"
)]
fn control_wakeup_flushes_immediately_while_stream_is_idle() {
    let (socket, mut bridge, r) = pair(Mode::Interactive, 0, 1);
    let (mut client, tx) = Connection::open(socket, true, &r).unwrap();

    std::thread::scope(|scope| {
        let reader = scope.spawn(|| client.next(&r, || Ok(())));
        std::thread::sleep(Duration::from_millis(30));

        let sent_at_us = now_monotonic_us();
        tx.send(Control::Release).unwrap();
        r.wake();

        let mut hello = [0u8; 10];
        bridge.read_exact(&mut hello).unwrap();
        let mut release = [0u8; 1];
        bridge.read_exact(&mut release).unwrap();
        let control_latency_us = now_monotonic_us().saturating_sub(sent_at_us);
        assert_eq!(release, [0x13]);
        assert!(
            control_latency_us < 50_000,
            "control wakeup latency {control_latency_us}us exceeded 50ms"
        );

        r.cancel();
        assert!(reader.join().unwrap().is_err());
    });
}

#[cfg(unix)]
#[test]
#[expect(
    clippy::disallowed_methods,
    reason = "paces fragmented TCP writes to exercise partial reads across poll(2) waits"
)]
fn partial_frame_across_writes_and_stall_deadline_work() {
    let (socket, mut bridge, r) = pair(Mode::ViewOnly, 0, 0);
    let (mut client, _tx) = Connection::open(socket, true, &r).unwrap();
    let payload = b"\0\0\x01\x65\xaa\xbb";
    let frame = packet(2, payload);

    std::thread::scope(|scope| {
        let sender = scope.spawn(|| {
            bridge.write_all(&frame[..1]).unwrap();
            std::thread::sleep(Duration::from_millis(20));
            bridge.write_all(&frame[1..10]).unwrap();
            std::thread::sleep(Duration::from_millis(20));
            bridge.write_all(&frame[10..]).unwrap();
        });
        assert_eq!(
            client.next_with_timeout(&r, 500_000, || Ok(())).unwrap(),
            Frame::Video {
                key: true,
                pts_us: 0x1020304050607080,
                data: payload.to_vec(),
            }
        );
        sender.join().unwrap();
    });

    // Now write an incomplete frame and confirm the real stall deadline fires without polling.
    bridge.write_all(&[2, 0, 0]).unwrap();
    let wakes_before = r.wake_handle.poll_wakes();
    let started_us = now_monotonic_us();
    let err = client.next_with_timeout(&r, 80_000, || Ok(())).unwrap_err();
    let elapsed_us = now_monotonic_us().saturating_sub(started_us);
    let wakes = r.wake_handle.poll_wakes() - wakes_before;
    assert_eq!(err.kind(), io::ErrorKind::TimedOut);
    assert!(err.to_string().contains("stopped responding"), "{err}");
    assert!(
        (70_000..300_000).contains(&elapsed_us),
        "stall deadline elapsed {elapsed_us}us"
    );
    assert!(
        wakes <= 2,
        "expected minimal wakeups on partial stall (socket read + deadline), got {wakes}"
    );
}

pub(super) fn websocket_request(bridge: &mut TcpStream) -> String {
    let mut bytes = Vec::new();
    while !bytes.ends_with(b"\r\n\r\n") {
        assert!(bytes.len() < 8192);
        let mut byte = [0];
        bridge.read_exact(&mut byte).unwrap();
        bytes.push(byte[0]);
    }
    let request = String::from_utf8(bytes).unwrap();
    let mut lines = request.lines();
    assert_eq!(lines.next(), Some("GET /sw-emu-stream HTTP/1.1"));
    assert_eq!(
        lines.next().unwrap(),
        format!("Host: {}", bridge.local_addr().unwrap())
    );
    assert_eq!(lines.next(), Some("Upgrade: websocket"));
    assert_eq!(lines.next(), Some("Connection: Upgrade"));
    let key = lines
        .next()
        .unwrap()
        .strip_prefix("Sec-WebSocket-Key: ")
        .unwrap();
    assert_eq!(key.len(), 24);
    assert!(key.ends_with("=="));
    assert_eq!(lines.next(), Some("Sec-WebSocket-Version: 13"));
    ws::accept(key)
}

pub(super) fn masked_frame(bridge: &mut TcpStream, opcode: u8) -> Vec<u8> {
    let mut header = [0; 2];
    bridge.read_exact(&mut header).unwrap();
    assert_eq!(header[0], 0x80 | opcode);
    assert_ne!(header[1] & 0x80, 0, "client frame must be masked");
    let mut len = usize::from(header[1] & 127);
    if len == 126 {
        let mut bytes = [0; 2];
        bridge.read_exact(&mut bytes).unwrap();
        len = usize::from(u16::from_be_bytes(bytes));
    }
    let mut mask = [0; 4];
    bridge.read_exact(&mut mask).unwrap();
    let mut data = vec![0; len];
    bridge.read_exact(&mut data).unwrap();
    for (i, byte) in data.iter_mut().enumerate() {
        *byte ^= mask[i % 4];
    }
    data
}

#[test]
fn websocket_video_and_takeover_preserve_grants_and_mask_every_client_frame() {
    for mode in [Mode::ViewOnly, Mode::Interactive] {
        let (socket, mut bridge, request) = sockets(mode);
        let mut video = vec![0; 65536];
        video[..4].copy_from_slice(b"\0\0\x01\x65");
        std::thread::scope(|scope| {
            let server = scope.spawn(|| {
                let accept = websocket_request(&mut bridge);
                write!(
                    bridge,
                    "HTTP/1.1 101 Switching Protocols\r\nupgrade: WebSocket\r\n\
                    Connection: keep-alive, Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n"
                )
                .unwrap();
                let mut hello = *b"SWEM\x01\0\0\x02\xc3\xa9";
                hello[5] = mode as u8;
                assert_eq!(masked_frame(&mut bridge, 2), hello);

                // Split the reply around a Ping. The final fragment also starts a video packet.
                let mut reply = *b"SWEM\x01\0\0\x01\x04\x38\x07\x80";
                reply[6] = mode as u8;
                bridge.write_all(&[0x02, 4]).unwrap();
                bridge.write_all(&reply[..4]).unwrap();
                bridge.write_all(b"\x89\x02hi\x8a\x00").unwrap();
                assert_eq!(masked_frame(&mut bridge, 10), b"hi");
                bridge.write_all(&[0x80, 8 + 13]).unwrap();
                bridge.write_all(&reply[4..]).unwrap();
                let packet = packet(2, &video);
                bridge.write_all(&packet[..13]).unwrap();
                bridge.write_all(&[0x82, 127]).unwrap();
                bridge
                    .write_all(&(video.len() as u64).to_be_bytes())
                    .unwrap();
                bridge.write_all(&video).unwrap();
                if mode == Mode::Interactive {
                    let mut text = vec![0x12, 0, 128];
                    text.extend([b'a'; 128]);
                    assert_eq!(masked_frame(&mut bridge, 2), text);
                    assert_eq!(masked_frame(&mut bridge, 2), [0x13]);
                }
                let mut extra = Vec::new();
                bridge.read_to_end(&mut extra).unwrap();
                assert!(extra.is_empty(), "view-only or post-release input leaked");
            });
            let (mut client, tx) = Connection::open(socket, false, &request).unwrap();
            assert_eq!(client.grant.mode, mode);
            assert_eq!(client.grant.codec, Codec::H264);
            tx.send(Control::Text("a".repeat(128))).unwrap();
            tx.send(Control::Release).unwrap();
            tx.send(Control::Key { up: false, code: 4 }).unwrap();
            assert_eq!(
                client.next(&request, || Ok(())).unwrap(),
                Frame::Video {
                    key: true,
                    pts_us: 0x1020304050607080,
                    data: video.clone()
                }
            );
            assert_eq!(client.grant.mode, Mode::ViewOnly);
            drop(client);
            server.join().unwrap();
        });
    }
}

#[test]
fn websocket_refusals_never_receive_the_stream_handshake() {
    for (response, reason) in [
        ("HTTP/1.1 403 Forbidden\r\n\r\n".to_owned(), "101"),
        ("HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: wrong\r\n\r\n".to_owned(), "Sec-WebSocket-Accept"),
        ("x".repeat(8192), "8 KiB"),
    ] {
        let (socket, mut bridge, request) = sockets(Mode::Interactive);
        bridge.write_all(response.as_bytes()).unwrap();
        let err = Connection::open(socket, false, &request).err().unwrap();
        assert!(err.to_string().contains(reason), "{err}");
        websocket_request(&mut bridge);
        assert_eq!(bridge.read(&mut [0]).unwrap(), 0);
    }
}
