//! NetherNet message segmentation on `ReliableDataChannel`.
//!
//! Every data-channel message is `[remaining: u8][payload...]`. A payload that fits in one
//! message is sent with `remaining = 0`. A larger payload is cut into chunks of at most
//! `segment_size` bytes; the first carries `remaining = total - 1` and each following one
//! counts down to `0`, which marks the last segment. At most 255 segments make one payload.
//!
//! `segment_size` is the negotiated SCTP max message size minus the one-byte prefix. Vanilla
//! advertises `a=max-message-size:262144`, so the usual segment size is 262143 bytes.
//! (Ported from go-nethernet `conn.go` / `message.go`.)

use std::fmt;

/// Segment payload size when nothing else is negotiated: 256 KiB minus the prefix byte.
pub const DEFAULT_SEGMENT_SIZE: usize = 262_143;
/// The `max-message-size` vanilla peers advertise in their SDP.
pub const MAX_MESSAGE_SIZE: u32 = 262_144;
/// A payload may span at most this many segments (the prefix is a u8 count).
pub const MAX_SEGMENTS: usize = 255;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SegmentError {
    /// A data-channel message shorter than two bytes (prefix plus at least one payload byte).
    TooShort(usize),
    /// The remaining-segment count did not continue the message being reassembled.
    Sequence { expected: u8, got: u8 },
    /// The payload needs more than [`MAX_SEGMENTS`] segments.
    TooLarge { len: usize, segments: usize },
}

impl fmt::Display for SegmentError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SegmentError::TooShort(n) => write!(f, "segment of {n} bytes is too short"),
            SegmentError::Sequence { expected, got } => {
                write!(
                    f,
                    "invalid promised segments: expected {expected}, got {got}"
                )
            }
            SegmentError::TooLarge { len, segments } => write!(
                f,
                "payload of {len} bytes needs {segments} segments (max {MAX_SEGMENTS})"
            ),
        }
    }
}

impl std::error::Error for SegmentError {}

/// Number of segments `len` bytes need at `segment_size` (0 for an empty payload).
pub fn segment_count(len: usize, segment_size: usize) -> usize {
    if len == 0 {
        0
    } else {
        (len - 1) / segment_size.max(1) + 1
    }
}

/// Split `payload` into prefixed data-channel messages. An empty payload produces no messages,
/// as in the reference implementation.
pub fn split(payload: &[u8], segment_size: usize) -> Result<Vec<Vec<u8>>, SegmentError> {
    let segment_size = segment_size.max(1);
    let total = segment_count(payload.len(), segment_size);
    if total > MAX_SEGMENTS {
        return Err(SegmentError::TooLarge {
            len: payload.len(),
            segments: total,
        });
    }
    let mut out = Vec::with_capacity(total);
    for (i, chunk) in payload.chunks(segment_size).enumerate() {
        let mut msg = Vec::with_capacity(chunk.len() + 1);
        msg.push((total - 1 - i) as u8);
        msg.extend_from_slice(chunk);
        out.push(msg);
    }
    Ok(out)
}

/// Reassembles segments received on one data channel, in order.
#[derive(Debug, Default)]
pub struct Reassembler {
    /// Remaining count of the last segment received while a payload is incomplete.
    remaining: u8,
    buf: Vec<u8>,
}

impl Reassembler {
    pub fn new() -> Reassembler {
        Reassembler::default()
    }

    /// Feed one data-channel message. Returns the payload once its last segment arrived. Any
    /// error is unrecoverable for the connection (the stream can no longer be resynchronised).
    pub fn push(&mut self, msg: &[u8]) -> Result<Option<Vec<u8>>, SegmentError> {
        if msg.len() < 2 {
            return Err(SegmentError::TooShort(msg.len()));
        }
        let remaining = msg[0];
        if self.remaining > 0 && self.remaining - 1 != remaining {
            return Err(SegmentError::Sequence {
                expected: self.remaining - 1,
                got: remaining,
            });
        }
        self.remaining = remaining;
        if remaining == 0 && self.buf.is_empty() {
            // Fast path: unsegmented payload.
            return Ok(Some(msg[1..].to_vec()));
        }
        self.buf.extend_from_slice(&msg[1..]);
        if remaining > 0 {
            return Ok(None);
        }
        Ok(Some(std::mem::take(&mut self.buf)))
    }

    /// True while a segmented payload is partially received.
    pub fn in_progress(&self) -> bool {
        self.remaining > 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn single_segment() {
        let msgs = split(b"hello", DEFAULT_SEGMENT_SIZE).unwrap();
        assert_eq!(msgs, vec![b"\x00hello".to_vec()]);
        let mut r = Reassembler::new();
        assert_eq!(r.push(&msgs[0]).unwrap(), Some(b"hello".to_vec()));
        assert!(!r.in_progress());
    }

    #[test]
    fn empty_payload_sends_nothing() {
        assert!(split(b"", 10).unwrap().is_empty());
    }

    #[test]
    fn exact_multiple_and_remainder() {
        let data: Vec<u8> = (0..30u8).collect();
        let msgs = split(&data, 10).unwrap();
        assert_eq!(msgs.len(), 3);
        assert_eq!(msgs[0][0], 2);
        assert_eq!(msgs[1][0], 1);
        assert_eq!(msgs[2][0], 0);
        assert!(msgs.iter().all(|m| m.len() == 11));

        let msgs = split(&data[..31.min(data.len())], 7).unwrap();
        assert_eq!(msgs.len(), 5);
        assert_eq!(msgs.last().unwrap().len(), 1 + 2);
    }

    #[test]
    fn multi_segment_round_trip() {
        let data: Vec<u8> = (0..1_000_000u32).map(|i| (i * 7) as u8).collect();
        let msgs = split(&data, DEFAULT_SEGMENT_SIZE).unwrap();
        assert_eq!(msgs.len(), 4);
        assert_eq!(msgs[0][0], 3);
        let mut r = Reassembler::new();
        for m in &msgs[..3] {
            assert_eq!(r.push(m).unwrap(), None);
            assert!(r.in_progress());
        }
        assert_eq!(r.push(&msgs[3]).unwrap(), Some(data));
        // Next payload starts clean.
        assert_eq!(r.push(b"\x00x").unwrap(), Some(b"x".to_vec()));
    }

    #[test]
    fn too_many_segments() {
        let data = vec![0u8; 256];
        assert_eq!(
            split(&data, 1),
            Err(SegmentError::TooLarge {
                len: 256,
                segments: 256
            })
        );
        assert_eq!(split(&data[..255], 1).unwrap().len(), 255);
        assert_eq!(split(&data[..255], 1).unwrap()[0][0], 254);
    }

    #[test]
    fn interleaving_errors() {
        // A new payload starting while one is incomplete.
        let mut r = Reassembler::new();
        assert_eq!(r.push(b"\x02aa").unwrap(), None);
        assert_eq!(
            r.push(b"\x00bb"),
            Err(SegmentError::Sequence {
                expected: 1,
                got: 0
            })
        );
        // A count that goes up.
        let mut r = Reassembler::new();
        assert_eq!(r.push(b"\x01aa").unwrap(), None);
        assert_eq!(
            r.push(b"\x05bb"),
            Err(SegmentError::Sequence {
                expected: 0,
                got: 5
            })
        );
        // Skipped segment.
        let mut r = Reassembler::new();
        assert_eq!(r.push(b"\x03aa").unwrap(), None);
        assert!(r.push(b"\x01bb").is_err());
    }

    #[test]
    fn short_messages_rejected() {
        let mut r = Reassembler::new();
        assert_eq!(r.push(b""), Err(SegmentError::TooShort(0)));
        assert_eq!(r.push(b"\x00"), Err(SegmentError::TooShort(1)));
    }
}
