use super::*;
use crate::emulator_stream::wire::Codec;
use crate::screen_input::local_to_stream_norm;
use std::net::TcpListener;

fn packet(kind: u8, payload: &[u8]) -> Vec<u8> {
    let mut bytes = vec![kind];
    bytes.extend(0x1020304050607080_u64.to_be_bytes());
    bytes.extend((payload.len() as u32).to_be_bytes());
    bytes.extend(payload);
    bytes
}

fn pair(mode: Mode, status: u8, grant: u8) -> (TcpStream, TcpStream, Request) {
    let mut r = AppState::scene_machines_mobile_embedded()
        .embedded_emulator
        .unwrap()
        .request;
    r.mode = mode;
    r.target.boot = "é".into();
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
    let (mut server, _) = listener.accept().unwrap();
    server
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    let mut reply = *b"SWEM\x01\0\0\x02\x04\x38\x07\x80";
    reply[5] = status;
    reply[6] = grant;
    server.write_all(&reply).unwrap();
    (client, server, r)
}

#[test]
fn view_only_receives_config_and_frames_and_never_writes_controls() {
    let (socket, mut bridge, r) = pair(Mode::ViewOnly, 0, 0);
    let (mut c, tx) = Connection::open(socket, &r).unwrap();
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
    let (mut c, tx) = Connection::open(socket, &r).unwrap();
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
        let err = Connection::open(socket, &r).err().unwrap();
        assert!(err.to_string().contains(message));
        let mut bytes = Vec::new();
        bridge.read_to_end(&mut bytes).unwrap();
        assert_eq!(bytes.len(), 10);
    }
    let (socket, _bridge, mut r) = pair(Mode::Interactive, 0, 0);
    r.target.boot = "A".repeat(129);
    assert!(Connection::open(socket, &r).is_err());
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
    let (mut client, tx) = Connection::open(socket, &r).unwrap();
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
    let (mut client, tx) = Connection::open(socket, &r).unwrap();
    bridge.write_all(&[2, 0, 0]).unwrap();
    let mut ticks = 0;
    let err = client
        .next(&r, || {
            ticks += 1;
            if ticks == 3 {
                tx.send(Control::Release).unwrap();
            }
            if ticks == 5 {
                r.cancel();
            }
            Ok(())
        })
        .unwrap_err();
    assert!(err.to_string().contains("closed"));
    drop(client);
    let mut bytes = Vec::new();
    bridge.read_to_end(&mut bytes).unwrap();
    assert_eq!(&bytes[10..], &[0x13]);
}
