use super::tests::{masked_frame, packet, pair, sockets, websocket_request};
use super::*;

#[test]
#[expect(
    clippy::disallowed_methods,
    reason = "streams WebSocket pings faster than the deadline to prove continuous traffic cannot extend it"
)]
fn websocket_control_frames_cannot_bypass_handshake_or_frame_deadlines() {
    // 1. Handshake deadline fires even while the server continuously sends WebSocket Pings.
    let (socket, mut bridge, request) = sockets(Mode::ViewOnly);
    let stop_ping = Arc::new(AtomicBool::new(false));
    let ping_flag = Arc::clone(&stop_ping);
    let started_us = now_monotonic_us();
    let err = std::thread::scope(|scope| {
        let server = scope.spawn(|| {
            let accept = websocket_request(&mut bridge);
            write!(
                bridge,
                "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\n\
                Connection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n"
            )
            .unwrap();
            let _ = masked_frame(&mut bridge, 2);
            bridge.set_nonblocking(true).unwrap();
            let mut drain = [0u8; 256];
            while !ping_flag.load(Ordering::Acquire) {
                drop(bridge.read(&mut drain));
                if matches!(bridge.write_all(b"\x89\x00"), Err(e) if e.kind() != io::ErrorKind::WouldBlock)
                {
                    break;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        });
        let err = Connection::open_with_timeout(socket, false, &request, 80_000)
            .err()
            .unwrap();
        stop_ping.store(true, Ordering::Release);
        server.join().unwrap();
        err
    });
    let elapsed_us = now_monotonic_us().saturating_sub(started_us);
    assert_eq!(err.kind(), io::ErrorKind::TimedOut, "{err}");
    assert!(
        elapsed_us < 400_000,
        "handshake deadline bypassed: {elapsed_us}us"
    );

    // 2. Frame stall deadline fires even while the server continuously sends WebSocket Pings
    //    inside a fragmented binary message.
    let (socket, mut bridge, request) = sockets(Mode::ViewOnly);
    let stop_ping = Arc::new(AtomicBool::new(false));
    let ping_flag = Arc::clone(&stop_ping);
    std::thread::scope(|scope| {
        let server = scope.spawn(|| {
            let accept = websocket_request(&mut bridge);
            write!(
                bridge,
                "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\n\
                Connection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n"
            )
            .unwrap();
            let _ = masked_frame(&mut bridge, 2);
            let reply = *b"SWEM\x01\0\0\x02\x04\x38\x07\x80";
            bridge.write_all(&[0x82, reply.len() as u8]).unwrap();
            bridge.write_all(&reply).unwrap();
            // Start a fragmented binary frame and keep sending Pings without ever completing it.
            bridge.write_all(&[0x02, 1, 2]).unwrap();
            bridge.set_nonblocking(true).unwrap();
            let mut drain = [0u8; 256];
            while !ping_flag.load(Ordering::Acquire) {
                drop(bridge.read(&mut drain));
                if matches!(bridge.write_all(b"\x89\x00"), Err(e) if e.kind() != io::ErrorKind::WouldBlock)
                {
                    break;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        });
        let (mut client, _tx) = Connection::open(socket, false, &request).unwrap();
        let frame_started_us = now_monotonic_us();
        let err = client
            .next_with_timeout(&request, 80_000, || Ok(()))
            .unwrap_err();
        let frame_elapsed_us = now_monotonic_us().saturating_sub(frame_started_us);
        stop_ping.store(true, Ordering::Release);
        drop(client);
        server.join().unwrap();
        assert_eq!(err.kind(), io::ErrorKind::TimedOut, "{err}");
        assert!(
            frame_elapsed_us < 400_000,
            "frame stall deadline bypassed: {frame_elapsed_us}us"
        );
    });
}

#[test]
#[expect(
    clippy::disallowed_methods,
    reason = "drips reads slowly from a saturated loopback socket to force partial writes"
)]
fn write_all_enforces_one_absolute_deadline_across_partial_writes() {
    let (mut client, mut server, request) = sockets(Mode::ViewOnly);
    client.set_nonblocking(true).unwrap();
    let wake = request.wake_handle.init().unwrap();
    let filler = vec![0x5a_u8; 64 * 1024];
    loop {
        match client.write(&filler) {
            Ok(0) => break,
            Ok(_) => continue,
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
            Err(e) => panic!("unexpected fill error: {e}"),
        }
    }

    let mut writer = SocketWriter {
        socket: client,
        wake,
        stop: request.stop.clone(),
        wake_handle: request.wake_handle.clone(),
        timeout_us: 100_000,
    };
    let payload = vec![0xa5_u8; 4 * 1024 * 1024];
    let stop_reader = Arc::new(AtomicBool::new(false));
    let reader_flag = Arc::clone(&stop_reader);
    let started_us = now_monotonic_us();
    let err = std::thread::scope(|scope| {
        let drainer = scope.spawn(|| {
            // Drain small chunks frequently so each individual write would reset a naive timeout.
            let mut buf = [0u8; 4096];
            while !reader_flag.load(Ordering::Acquire) {
                match server.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => std::thread::sleep(Duration::from_millis(20)),
                }
            }
        });
        let err = writer.write_all(&payload).unwrap_err();
        stop_reader.store(true, Ordering::Release);
        drainer.join().unwrap();
        err
    });
    let elapsed_us = now_monotonic_us().saturating_sub(started_us);
    assert_eq!(err.kind(), io::ErrorKind::TimedOut, "{err}");
    assert!(
        (80_000..400_000).contains(&elapsed_us),
        "write deadline was not bounded to ~100ms: {elapsed_us}us"
    );
}

#[test]
fn closing_connection_releases_wake_pipe_while_cancel_handle_remains() {
    let (socket, _bridge, request) = pair(Mode::ViewOnly, 0, 0);
    let cancel = request.cancel_handle();
    let (client, _tx) = Connection::open(socket, true, &request).unwrap();
    assert!(request.wake_handle.has_pipe());
    drop(client);
    assert!(
        !request.wake_handle.has_pipe(),
        "wake pipe descriptors must be cleared when connection drops"
    );
    // Cancelling through the lightweight handle after exit is a safe no-op.
    cancel.cancel();
    assert!(request.stopped());
    assert!(!request.wake_handle.has_pipe());
}

#[test]
fn wake_pipe_hup_errors_while_socket_hup_drains_buffered_bytes() {
    // Wake pipe with its write end dropped reports POLLHUP and must return BrokenPipe immediately.
    let (socket, _bridge, request) = sockets(Mode::ViewOnly);
    socket.set_nonblocking(true).unwrap();
    let (rx, tx) = rustix::pipe::pipe().unwrap();
    drop(tx);
    let (_spare_rx, spare_tx) = rustix::pipe::pipe().unwrap();
    let pipe = PipeFds { rx, tx: spare_tx };
    let err = wait_fds(
        &socket,
        &pipe,
        rustix::event::PollFlags::IN,
        100_000,
        &request.wake_handle,
    )
    .err()
    .unwrap();
    assert_eq!(err.kind(), io::ErrorKind::BrokenPipe, "{err}");

    // Socket POLLHUP must still retry read so buffered bytes arrive before EOF.
    let (socket, mut bridge, request) = pair(Mode::ViewOnly, 0, 0);
    let (mut client, _tx) = Connection::open(socket, true, &request).unwrap();
    let mut hello = [0u8; 10];
    bridge.read_exact(&mut hello).unwrap();
    bridge.write_all(&packet(5, &[])).unwrap();
    bridge.shutdown(std::net::Shutdown::Write).unwrap();
    assert_eq!(client.next(&request, || Ok(())).unwrap(), Frame::Heartbeat);
    assert_eq!(
        client.next(&request, || Ok(())).unwrap_err().kind(),
        io::ErrorKind::UnexpectedEof
    );
}
