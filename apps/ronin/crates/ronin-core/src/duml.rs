//! DJI DUML v1 frames, the wire format the Ronin-SC speaks on its FFF4 (notify) and FFF5
//! (write without response) characteristics.
//!
//! ```text
//! byte  0     1..2                 3     4       5         6..7  8      9        10      11..     last 2
//!       0x55  length | ver << 10   crc8  sender  receiver  seq   flags  cmd set  cmd id  payload  crc16
//! ```
//!
//! Multi-byte fields are little-endian. `length` (10 bits) counts the whole frame and the version
//! is 1. The CRC8 covers bytes 0..3, the CRC16 everything before it; both are reflected (CRC8
//! poly 0x8C seed 0x77, CRC16 poly 0x8408 seed 0x3692). An address packs a device type in its
//! low 5 bits and an index in its high 3.

use std::fmt;

pub const SOF: u8 = 0x55;
pub const VERSION: u16 = 1;
pub const HEADER_LEN: usize = 11;
pub const MIN_LEN: usize = HEADER_LEN + 2;
pub const MAX_LEN: usize = 0x3FF;
pub const MAX_PAYLOAD: usize = MAX_LEN - MIN_LEN;

/// Flags: bit 7 marks a response (an ACK), bit 6 asks the receiver to acknowledge.
pub const FLAG_NO_ACK: u8 = 0x00;
pub const FLAG_NEED_ACK: u8 = 0x40;
pub const FLAG_RESPONSE: u8 = 0x80;

/// A DUML address: device `kind` (type, 5 bits) and `index` (id, 3 bits).
pub const fn address(kind: u8, index: u8) -> u8 {
    (index << 5) | (kind & 0x1F)
}

/// Reflected CRC8, poly 0x8C, seed 0x77: the header check.
pub fn crc8(bytes: &[u8]) -> u8 {
    let mut crc: u8 = 0x77;
    for &b in bytes {
        crc ^= b;
        for _ in 0..8 {
            crc = if crc & 1 != 0 { (crc >> 1) ^ 0x8C } else { crc >> 1 };
        }
    }
    crc
}

/// Reflected CRC16, poly 0x8408, seed 0x3692: the whole-frame check.
pub fn crc16(bytes: &[u8]) -> u16 {
    let mut crc: u16 = 0x3692;
    for &b in bytes {
        crc ^= u16::from(b);
        for _ in 0..8 {
            crc = if crc & 1 != 0 { (crc >> 1) ^ 0x8408 } else { crc >> 1 };
        }
    }
    crc
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Frame {
    pub sender: u8,
    pub receiver: u8,
    pub seq: u16,
    pub flags: u8,
    pub cmd_set: u8,
    pub cmd_id: u8,
    pub payload: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FrameError {
    TooShort,
    BadStart,
    BadHeaderCrc,
    BadVersion(u16),
    BadLength { declared: usize, actual: usize },
    BadCrc,
}

impl fmt::Display for FrameError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FrameError::TooShort => write!(f, "shorter than a DUML header"),
            FrameError::BadStart => write!(f, "doesn't start with 0x55"),
            FrameError::BadHeaderCrc => write!(f, "header CRC8 mismatch"),
            FrameError::BadVersion(v) => write!(f, "DUML version {v}, expected 1"),
            FrameError::BadLength { declared, actual } => write!(f, "declares {declared} bytes, has {actual}"),
            FrameError::BadCrc => write!(f, "frame CRC16 mismatch"),
        }
    }
}

impl std::error::Error for FrameError {}

impl Frame {
    pub fn is_response(&self) -> bool {
        self.flags & FLAG_RESPONSE != 0
    }

    /// The frame's bytes. Payloads longer than [`MAX_PAYLOAD`] are a programming error.
    pub fn encode(&self) -> Vec<u8> {
        assert!(self.payload.len() <= MAX_PAYLOAD, "DUML payload of {} bytes is too long", self.payload.len());
        let len = MIN_LEN + self.payload.len();
        let length_version = len as u16 | (VERSION << 10);
        let mut out = Vec::with_capacity(len);
        out.push(SOF);
        out.extend_from_slice(&length_version.to_le_bytes());
        out.push(crc8(&out));
        out.extend_from_slice(&[self.sender, self.receiver]);
        out.extend_from_slice(&self.seq.to_le_bytes());
        out.extend_from_slice(&[self.flags, self.cmd_set, self.cmd_id]);
        out.extend_from_slice(&self.payload);
        let crc = crc16(&out);
        out.extend_from_slice(&crc.to_le_bytes());
        out
    }

    /// Parses exactly one frame.
    pub fn decode(bytes: &[u8]) -> Result<Frame, FrameError> {
        if bytes.len() < 4 {
            return Err(FrameError::TooShort);
        }
        if bytes[0] != SOF {
            return Err(FrameError::BadStart);
        }
        if crc8(&bytes[..3]) != bytes[3] {
            return Err(FrameError::BadHeaderCrc);
        }
        let length_version = u16::from_le_bytes([bytes[1], bytes[2]]);
        if length_version >> 10 != VERSION {
            return Err(FrameError::BadVersion(length_version >> 10));
        }
        let declared = usize::from(length_version & 0x3FF);
        if declared < MIN_LEN || declared != bytes.len() {
            return Err(FrameError::BadLength { declared, actual: bytes.len() });
        }
        let body = declared - 2;
        if crc16(&bytes[..body]) != u16::from_le_bytes([bytes[body], bytes[body + 1]]) {
            return Err(FrameError::BadCrc);
        }
        Ok(Frame {
            sender: bytes[4],
            receiver: bytes[5],
            seq: u16::from_le_bytes([bytes[6], bytes[7]]),
            flags: bytes[8],
            cmd_set: bytes[9],
            cmd_id: bytes[10],
            payload: bytes[HEADER_LEN..body].to_vec(),
        })
    }
}

impl fmt::Display for Frame {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{:02x}->{:02x} seq {:5} flags {:02x} cmd {:02x}/{:02x} [{}]",
            self.sender,
            self.receiver,
            self.seq,
            self.flags,
            self.cmd_set,
            self.cmd_id,
            hex(&self.payload)
        )
    }
}

/// Reassembles frames from a byte stream: notifications may split a frame or carry several, and
/// noise or a corrupt frame is skipped by resynchronising on the next 0x55.
#[derive(Debug, Default)]
pub struct StreamDecoder {
    buf: Vec<u8>,
    dropped: usize,
}

impl StreamDecoder {
    pub fn new() -> StreamDecoder {
        StreamDecoder::default()
    }

    /// Adds bytes and returns every frame they complete, in order.
    pub fn push(&mut self, bytes: &[u8]) -> Vec<Frame> {
        self.buf.extend_from_slice(bytes);
        let mut frames = Vec::new();
        let mut at = 0;
        loop {
            match self.buf[at..].iter().position(|&b| b == SOF) {
                Some(skip) => {
                    self.dropped += skip;
                    at += skip;
                }
                None => {
                    self.dropped += self.buf.len() - at;
                    at = self.buf.len();
                    break;
                }
            }
            let rest = &self.buf[at..];
            if rest.len() < 4 {
                break;
            }
            let length_version = u16::from_le_bytes([rest[1], rest[2]]);
            let len = usize::from(length_version & 0x3FF);
            if crc8(&rest[..3]) != rest[3] || length_version >> 10 != VERSION || len < MIN_LEN {
                self.dropped += 1;
                at += 1;
                continue;
            }
            if rest.len() < len {
                break;
            }
            match Frame::decode(&rest[..len]) {
                Ok(frame) => {
                    frames.push(frame);
                    at += len;
                }
                Err(_) => {
                    self.dropped += 1;
                    at += 1;
                }
            }
        }
        self.buf.drain(..at);
        frames
    }

    /// Bytes skipped so far while resynchronising.
    pub fn dropped(&self) -> usize {
        self.dropped
    }

    /// Bytes held for a frame that hasn't finished arriving.
    pub fn pending(&self) -> usize {
        self.buf.len()
    }
}

/// Bytes as lowercase hex pairs separated by spaces.
pub fn hex(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 3);
    for (i, b) in bytes.iter().enumerate() {
        if i > 0 {
            s.push(' ');
        }
        s.push_str(&format!("{b:02x}"));
    }
    s
}
