//! RFC 6455 binary transport for the daemon's loopback HTTP preview.
//! The daemon handles upstream TLS and authentication. Only the framing changes here.
use std::io::{self, Read, Write};

const MAX_FRAME: u64 = 5 * 1024 * 1024;

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

fn random<const N: usize>() -> io::Result<[u8; N]> {
    let mut bytes = [0; N];
    getrandom::fill(&mut bytes).map_err(|e| io::Error::other(e.to_string()))?;
    Ok(bytes)
}

fn base64(bytes: &[u8]) -> String {
    const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let mut word = [0; 4];
        word[1..=chunk.len()].copy_from_slice(chunk);
        let bits = u32::from_be_bytes(word);
        for (i, shift) in [18, 12, 6, 0].into_iter().enumerate() {
            out.push(if i > chunk.len() {
                '='
            } else {
                ALPHABET[((bits >> shift) & 63) as usize] as char
            });
        }
    }
    out
}

// RFC 6455 section 4.2.2 uses SHA-1 over exactly 24 ASCII key bytes and the
// 36-byte GUID. The padded input always occupies two SHA-1 blocks.
pub(crate) fn accept(key: &str) -> String {
    let mut input = [0u8; 128];
    input[..24].copy_from_slice(key.as_bytes());
    input[24..60].copy_from_slice(b"258EAFA5-E914-47DA-95CA-C5AB0DC85B11");
    input[60] = 0x80;
    input[120..].copy_from_slice(&(60u64 * 8).to_be_bytes());
    let mut hash = [
        0x67452301u32,
        0xefcdab89,
        0x98badcfe,
        0x10325476,
        0xc3d2e1f0,
    ];
    for block in input.as_chunks::<64>().0 {
        let mut w = [0u32; 80];
        for (word, bytes) in w.iter_mut().zip(block.as_chunks::<4>().0) {
            *word = u32::from_be_bytes(*bytes);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let [mut a, mut b, mut c, mut d, mut e] = hash;
        for (i, word) in w.into_iter().enumerate() {
            let (f, k) = match i {
                0..20 => ((b & c) | (!b & d), 0x5a827999),
                20..40 => (b ^ c ^ d, 0x6ed9eba1),
                40..60 => ((b & c) | (b & d) | (c & d), 0x8f1bbcdc),
                _ => (b ^ c ^ d, 0xca62c1d6),
            };
            let next = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(word);
            [a, b, c, d, e] = [next, a, b.rotate_left(30), c, d];
        }
        for (h, value) in hash.iter_mut().zip([a, b, c, d, e]) {
            *h = h.wrapping_add(value);
        }
    }
    base64(hash.map(u32::to_be_bytes).as_flattened())
}

fn validate(headers: &[u8], key: &str) -> io::Result<()> {
    let mut lines = std::str::from_utf8(headers)
        .map_err(|_| invalid("Invalid WebSocket response headers"))?
        .split("\r\n");
    let mut status = lines.next().unwrap_or_default().split_ascii_whitespace();
    if status.next() != Some("HTTP/1.1") || status.next() != Some("101") {
        return Err(invalid(
            "Preview refused WebSocket upgrade (expected HTTP 101)",
        ));
    }
    let mut upgrade = false;
    let mut connection = false;
    let mut response = None;
    for line in lines.take_while(|line| !line.is_empty()) {
        let (name, value) = line
            .split_once(':')
            .ok_or_else(|| invalid("Malformed WebSocket header"))?;
        let value = value.trim_matches([' ', '\t']);
        if name.eq_ignore_ascii_case("upgrade") {
            upgrade |= value.eq_ignore_ascii_case("websocket");
        } else if name.eq_ignore_ascii_case("connection") {
            connection |= value
                .split(',')
                .any(|v| v.trim().eq_ignore_ascii_case("upgrade"));
        } else if name.eq_ignore_ascii_case("sec-websocket-accept") {
            if response.replace(value).is_some() {
                return Err(invalid("Duplicate Sec-WebSocket-Accept"));
            }
        } else if name.eq_ignore_ascii_case("sec-websocket-extensions")
            || name.eq_ignore_ascii_case("sec-websocket-protocol")
        {
            return Err(invalid("Unexpected WebSocket extension or subprotocol"));
        }
    }
    if !upgrade || !connection {
        return Err(invalid("Missing WebSocket Upgrade or Connection header"));
    }
    if response != Some(accept(key).as_str()) {
        return Err(invalid("Missing or invalid Sec-WebSocket-Accept"));
    }
    Ok(())
}

pub(crate) fn upgrade(io: &mut (impl Read + Write), port: u16) -> io::Result<()> {
    let key = base64(&random::<16>()?);
    let req = format!(
        "GET /sw-emu-stream HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\
        Upgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: {key}\r\n\
        Sec-WebSocket-Version: 13\r\n\r\n"
    );
    io.write_all(req.as_bytes())?;
    // Stop exactly at CRLF CRLF, even if the first frame shares the response packet.
    let mut headers = Vec::new();
    while headers.len() < 8192 {
        let mut byte = [0];
        io.read_exact(&mut byte)?;
        headers.push(byte[0]);
        if headers.ends_with(b"\r\n\r\n") {
            return validate(&headers, &key);
        }
    }
    Err(invalid("WebSocket response headers exceed 8 KiB"))
}

fn send(io: &mut impl Write, opcode: u8, data: &[u8]) -> io::Result<()> {
    let mask = random::<4>()?;
    let mut frame = Vec::with_capacity(data.len() + 14);
    frame.push(0x80 | opcode);
    match data.len() {
        0..=125 => frame.push(0x80 | data.len() as u8),
        126..=65535 => {
            frame.push(0xfe);
            frame.extend((data.len() as u16).to_be_bytes());
        }
        _ => {
            frame.push(0xff);
            frame.extend((data.len() as u64).to_be_bytes());
        }
    }
    frame.extend(mask);
    frame.extend(data.iter().enumerate().map(|(i, b)| b ^ mask[i % 4]));
    io.write_all(&frame)
}

pub(crate) struct Writer<T>(pub(crate) T);

impl<T: Write> Write for Writer<T> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        send(&mut self.0, 2, data)?;
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}

// One WebSocket frame can span the stream handshake and several media packets.
// Keep only framing state here. The underlying pump handles timeouts mid-header.
#[derive(Default)]
pub(crate) struct State {
    remaining: usize,
    fragmented: bool,
    closed: bool,
}

pub(crate) struct Stream<'a, T>(pub(crate) T, pub(crate) &'a mut State);

impl<T: Write> Write for Stream<'_, T> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        Writer(&mut self.0).write(data)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}

fn length(io: &mut impl Read, len: u8) -> io::Result<usize> {
    let size = match len {
        126 => {
            let mut bytes = [0; 2];
            io.read_exact(&mut bytes)?;
            u64::from(u16::from_be_bytes(bytes))
        }
        127 => {
            let mut bytes = [0; 8];
            io.read_exact(&mut bytes)?;
            u64::from_be_bytes(bytes)
        }
        _ => return Ok(len.into()),
    };
    if size > MAX_FRAME {
        return Err(invalid("WebSocket frame exceeds 5 MiB"));
    }
    if size < 126 || (len == 127 && size <= 65535) {
        return Err(invalid("Non-minimal WebSocket length"));
    }
    Ok(size as usize)
}

impl<T: Read + Write> Read for Stream<'_, T> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let Self(io, state) = self;
        if buf.is_empty() || state.closed {
            return Ok(0);
        }
        while state.remaining == 0 {
            let mut header = [0; 2];
            io.read_exact(&mut header)?;
            let [flags, len] = header;
            if flags & 0x70 != 0 || len & 0x80 != 0 {
                return Err(invalid("Unexpected WebSocket reserved bits or server mask"));
            }
            let fin = flags & 0x80 != 0;
            match flags & 15 {
                opcode @ (0 | 2) if (opcode == 0) == state.fragmented => {
                    state.remaining = length(io, len)?;
                    state.fragmented = !fin;
                }
                opcode @ (8..=10) if fin && len <= 125 => {
                    let mut payload = [0; 125];
                    let data = &mut payload[..usize::from(len)];
                    io.read_exact(data)?;
                    if opcode == 8 {
                        if len == 1 {
                            return Err(invalid("Invalid WebSocket close payload"));
                        }
                        state.closed = true;
                        send(io, 8, data)?;
                        return Ok(0);
                    }
                    if opcode == 9 {
                        send(io, 10, data)?;
                    }
                }
                _ => return Err(invalid("Invalid or unsupported WebSocket frame")),
            }
        }
        let limit = buf.len().min(state.remaining);
        let n = io.read(&mut buf[..limit])?;
        state.remaining -= n;
        Ok(n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn rfc6455_example_and_required_headers() {
        let key = base64(b"the sample nonce");
        assert_eq!(key, "dGhlIHNhbXBsZSBub25jZQ==");
        assert_eq!(accept(&key), "s3pPLMBiTxaQ9kYGzzhZRbK+xOo=");
        let headers = "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: s3pPLMBiTxaQ9kYGzzhZRbK+xOo=\r\n\r\n";
        validate(headers.as_bytes(), &key).unwrap();
        for field in ["Upgrade:", "Connection:", "Sec-WebSocket-Accept:"] {
            assert!(validate(headers.replace(field, "Other:").as_bytes(), &key).is_err());
        }
    }

    #[test]
    fn rejects_invalid_or_oversized_frames_before_reading_the_body() {
        for bytes in [
            &[0x81, 0][..],
            &[0x82, 128],
            &[0xc2, 0],
            &[0x80, 0],
            &[2, 0, 0x82, 0],
            &[9, 0],
            &[0x89, 126],
            &[0x82, 126, 0, 1],
            &[0x82, 127, 0, 0, 0, 0, 0, 0x50, 0, 1],
        ] {
            let mut state = State::default();
            let mut stream = Stream(Cursor::new(bytes.to_vec()), &mut state);
            assert_eq!(
                stream.read(&mut [0]).unwrap_err().kind(),
                io::ErrorKind::InvalidData
            );
        }
    }

    #[test]
    fn close_is_sticky_eof_and_gets_a_masked_reply() {
        let mut state = State::default();
        let mut io = Cursor::new(vec![0x88, 0]);
        let mut stream = Stream(&mut io, &mut state);
        assert_eq!(stream.read(&mut [0]).unwrap(), 0);
        assert_eq!(stream.read(&mut [0]).unwrap(), 0);
        assert_eq!(&io.get_ref()[2..4], &[0x88, 0x80]);
    }
}
