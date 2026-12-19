//! 9-byte framed wire protocol for `herdr-core` (`hc`).
//!
//! Frame layout after `hello { "framed": true }`:
//! `[channel: u32 LE][kind: u8][len: u32 LE][payload: [u8; len]]`

use std::io::{self, Read, Write};

pub const HEADER_LEN: usize = 9;
pub const MAX_PAYLOAD: usize = 16 << 20;
/// Initial stream flow-control credit window (256 KiB).
pub const WINDOW: usize = 256 * 1024;
/// Replenish credit in batches once at least this many bytes are consumed.
pub const CREDIT_THRESHOLD: usize = 32 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum FrameKind {
    Data = 0,
    Credit = 1,
    Close = 2,
    Resize = 3,
    Focus = 4,
    Facts = 5,
    AutomaticInput = 6,
    SizeControl = 7,
}

impl FrameKind {
    pub fn from_u8(raw: u8) -> io::Result<Self> {
        match raw {
            0 => Ok(Self::Data),
            1 => Ok(Self::Credit),
            2 => Ok(Self::Close),
            3 => Ok(Self::Resize),
            4 => Ok(Self::Focus),
            5 => Ok(Self::Facts),
            6 => Ok(Self::AutomaticInput),
            7 => Ok(Self::SizeControl),
            other => Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("unknown hc frame kind: {other}"),
            )),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub channel: u32,
    pub kind: FrameKind,
    pub payload: Vec<u8>,
}

pub fn encode_frame(channel: u32, kind: FrameKind, payload: &[u8]) -> io::Result<Vec<u8>> {
    if payload.len() > MAX_PAYLOAD {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("hc frame payload too large: {}", payload.len()),
        ));
    }
    let mut out = Vec::with_capacity(HEADER_LEN + payload.len());
    out.extend_from_slice(&channel.to_le_bytes());
    out.push(kind as u8);
    out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    out.extend_from_slice(payload);
    Ok(out)
}

pub fn write_frame<W: Write>(
    writer: &mut W,
    channel: u32,
    kind: FrameKind,
    payload: &[u8],
) -> io::Result<()> {
    let bytes = encode_frame(channel, kind, payload)?;
    writer.write_all(&bytes)
}

pub fn read_frame<R: Read>(reader: &mut R) -> io::Result<Frame> {
    let mut header = [0u8; HEADER_LEN];
    reader.read_exact(&mut header)?;
    let channel = u32::from_le_bytes([header[0], header[1], header[2], header[3]]);
    let kind = FrameKind::from_u8(header[4])?;
    let len = u32::from_le_bytes([header[5], header[6], header[7], header[8]]) as usize;
    if len > MAX_PAYLOAD {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("hc frame payload exceeds max: {len}"),
        ));
    }
    let mut payload = vec![0u8; len];
    if len > 0 {
        reader.read_exact(&mut payload)?;
    }
    Ok(Frame {
        channel,
        kind,
        payload,
    })
}

pub fn encode_credit(bytes: u32) -> [u8; 4] {
    bytes.to_le_bytes()
}

pub fn encode_resize(cols: u16, rows: u16) -> [u8; 4] {
    let mut out = [0u8; 4];
    out[..2].copy_from_slice(&cols.to_le_bytes());
    out[2..].copy_from_slice(&rows.to_le_bytes());
    out
}

pub fn encode_focus(focused: bool) -> [u8; 1] {
    [u8::from(focused)]
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn round_trips_framed_message() {
        let mut wire = Vec::new();
        write_frame(&mut wire, 7, FrameKind::Data, b"hello hc").unwrap();
        assert_eq!(wire.len(), HEADER_LEN + 8);
        let frame = read_frame(&mut Cursor::new(&wire)).unwrap();
        assert_eq!(frame.channel, 7);
        assert_eq!(frame.kind, FrameKind::Data);
        assert_eq!(frame.payload, b"hello hc");
    }

    #[test]
    fn encodes_resize_and_credit_le() {
        assert_eq!(encode_resize(120, 40), [120, 0, 40, 0]);
        assert_eq!(encode_credit(32768), [0, 128, 0, 0]);
        assert_eq!(encode_focus(true), [1]);
        assert_eq!(encode_focus(false), [0]);
    }
}
