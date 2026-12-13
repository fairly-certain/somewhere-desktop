//! sw-emu-stream v1. Media and input have different framing.
use std::io::{self, Read, Write};

use serde::Deserialize;

const MAGIC: &[u8; 5] = b"SWEM\x01";
const MAX_PAYLOAD: u32 = 4_194_304;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Mode {
    #[default]
    ViewOnly,
    Interactive,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Codec {
    H264,
    H265,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Grant {
    pub(crate) mode: Mode,
    pub(crate) codec: Codec,
    pub(crate) width: u16,
    pub(crate) height: u16,
}

#[derive(Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct State {
    pub(crate) controller: String,
    pub(crate) width: u16,
    pub(crate) height: u16,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Frame {
    Config(Vec<u8>),
    Video {
        key: bool,
        pts_us: u64,
        data: Vec<u8>,
    },
    State(State),
    Heartbeat,
}

#[derive(Debug)]
pub(crate) enum Control {
    Touch { action: u8, x: u16, y: u16 },
    Key { up: bool, code: u32 },
    Text(String),
    Release,
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

fn dimensions(w: u16, h: u16) -> io::Result<()> {
    // Limit decoder allocation independently of the compressed packet limit.
    if w == 0 || h == 0 || w > 8192 || h > 8192 || u32::from(w) * u32::from(h) > 16_777_216 {
        return Err(invalid("Invalid emulator screen dimensions"));
    }
    Ok(())
}

pub(crate) fn handshake(
    stream: &mut (impl Read + Write),
    mode: Mode,
    boot: &str,
) -> io::Result<Grant> {
    if boot.len() > 128 {
        return Err(invalid("Emulator boot ID exceeds 128 bytes"));
    }
    let mut request = MAGIC.to_vec();
    request.push(mode as u8);
    request.extend((boot.len() as u16).to_be_bytes());
    request.extend(boot.as_bytes());
    stream.write_all(&request)?;
    let mut reply = [0; 12];
    stream.read_exact(&mut reply)?;
    if &reply[..5] != MAGIC {
        return Err(invalid("Expected sw-emu-stream v1"));
    }
    match reply[5] {
        0 => (),
        1 => {
            return Err(invalid(
                "BootMismatch: emulator restarted. Refresh the machine.",
            ));
        }
        2 => return Err(invalid("InputRefused: the host refused control.")),
        3 => return Err(invalid("Busy: another viewer owns the stream.")),
        4 => {
            return Err(invalid(
                "Unavailable: the host cannot stream this emulator.",
            ));
        }
        _ => return Err(invalid("Invalid stream status")),
    }
    let mode = match reply[6] {
        0 => Mode::ViewOnly,
        1 if mode == Mode::Interactive => Mode::Interactive,
        1 => return Err(invalid("Unexpected upgrade of a view-only session")),
        _ => return Err(invalid("Invalid stream mode")),
    };
    let codec = match reply[7] {
        1 => Codec::H264,
        2 => Codec::H265,
        _ => return Err(invalid("Invalid stream codec")),
    };
    let width = u16::from_be_bytes([reply[8], reply[9]]);
    let height = u16::from_be_bytes([reply[10], reply[11]]);
    dimensions(width, height)?;
    Ok(Grant {
        mode,
        codec,
        width,
        height,
    })
}

pub(crate) fn read_frame(stream: &mut impl Read) -> io::Result<Frame> {
    let mut kind = [0];
    let mut pts = [0; 8];
    let mut len = [0; 4];
    stream.read_exact(&mut kind)?;
    stream.read_exact(&mut pts)?;
    stream.read_exact(&mut len)?;
    let size = u32::from_be_bytes(len);
    if size > MAX_PAYLOAD {
        return Err(invalid("Emulator frame exceeds 4 MiB"));
    }
    match (kind[0], size) {
        (5, 0) => return Ok(Frame::Heartbeat),
        (1..=4, 1..) => (),
        _ => return Err(invalid("Invalid emulator frame type or length")),
    }
    let mut data = vec![0; size as usize];
    stream.read_exact(&mut data)?;
    if kind[0] == 4 {
        let state: State = serde_json::from_slice(&data)?;
        dimensions(state.width, state.height)?;
        if !matches!(state.controller.as_str(), "agent" | "human" | "idle") {
            return Err(invalid("Invalid emulator controller"));
        }
        return Ok(Frame::State(state));
    }
    if !matches!(data.as_slice(), [0, 0, 1, _, ..] | [0, 0, 0, 1, _, ..]) {
        return Err(invalid("Expected Annex-B video"));
    }
    Ok(if kind[0] == 1 {
        Frame::Config(data)
    } else {
        Frame::Video {
            key: kind[0] == 2,
            pts_us: u64::from_be_bytes(pts),
            data,
        }
    })
}

/// Enforce the grant again on the socket thread, including already queued input.
pub(crate) fn send(stream: &mut impl Write, mode: &mut Mode, control: Control) -> io::Result<()> {
    if *mode != Mode::Interactive {
        return Ok(());
    }
    let mut bytes = Vec::with_capacity(6);
    match control {
        Control::Touch { action, x, y } if action <= 2 => {
            bytes.extend([0x10, action]);
            bytes.extend(x.to_be_bytes());
            bytes.extend(y.to_be_bytes());
        }
        Control::Key { up, code } => {
            bytes.extend([0x11, u8::from(up)]);
            bytes.extend(code.to_be_bytes());
        }
        Control::Text(text) if text.len() <= 1024 => {
            bytes.push(0x12);
            bytes.extend((text.len() as u16).to_be_bytes());
            bytes.extend(text.as_bytes());
        }
        Control::Release => {
            *mode = Mode::ViewOnly;
            bytes.push(0x13);
        }
        _ => return Err(invalid("Invalid emulator control")),
    }
    stream.write_all(&bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn handshake_validates_the_complete_reply_and_preserves_a_downgrade() {
        let reply = *b"SWEM\x01\x00\x00\x01\x02\x00\x04\x00";
        // With an empty boot ID the eight-byte request ends exactly where the reply starts.
        let exchange = |response: &[u8]| {
            let mut socket = Cursor::new([&[0; 8][..], response].concat());
            let result = handshake(&mut socket, Mode::Interactive, "");
            assert_eq!(&socket.into_inner()[..8], b"SWEM\x01\x01\x00\x00");
            result
        };
        assert_eq!(
            exchange(&reply).unwrap(),
            Grant {
                mode: Mode::ViewOnly,
                codec: Codec::H264,
                width: 512,
                height: 1024
            }
        );
        for (index, value) in [(0, 0), (4, 2), (7, 0), (7, 3), (8, 0), (10, 0), (8, 0xff)] {
            let mut bad = reply;
            bad[index] = value;
            assert!(exchange(&bad).is_err());
        }
        for end in 0..reply.len() {
            assert!(exchange(&reply[..end]).is_err());
        }
    }

    #[test]
    fn limits_are_inclusive_and_count_utf8_bytes() {
        let mut bytes = vec![0; 136];
        bytes.extend(b"SWEM\x01\0\0\x01\x02\0\x04\0");
        let mut stream = Cursor::new(bytes);
        handshake(&mut stream, Mode::ViewOnly, &"é".repeat(64)).unwrap();
        assert_eq!(&stream.get_ref()[6..8], &[0, 128]);
        let mut controls = Vec::new();
        let mut mode = Mode::Interactive;
        send(&mut controls, &mut mode, Control::Text("é".repeat(512))).unwrap();
        assert_eq!(&controls[..3], &[0x12, 4, 0]);
        assert_eq!(controls.len(), 1027);
        let mut frame = vec![2; 13 + MAX_PAYLOAD as usize];
        frame[9..13].copy_from_slice(&MAX_PAYLOAD.to_be_bytes());
        frame[13..16].copy_from_slice(&[0, 0, 1]);
        assert!(matches!(
            read_frame(&mut frame.as_slice()).unwrap(),
            Frame::Video { key: true, .. }
        ));
        frame.pop();
        assert_eq!(
            read_frame(&mut frame.as_slice()).unwrap_err().kind(),
            io::ErrorKind::UnexpectedEof
        );
    }
}
