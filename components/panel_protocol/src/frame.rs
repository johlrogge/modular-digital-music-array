//! Framing (ADR-023 §1): `COBS(postcard(message) ‖ CRC-32/ISO-HDLC LE)` plus a `0x00` delimiter.
//!
//! Nothing here allocates: encoding works in a caller-provided buffer and the decoder owns a
//! fixed `MAX_FRAME` buffer.

use core::fmt;
use core::marker::PhantomData;

use crc::{Crc, CRC_32_ISO_HDLC};
use serde::de::DeserializeOwned;
use serde::Serialize;

use crate::{MAX_FRAME, MAX_MESSAGE};

static CRC: Crc<u32> = Crc::<u32>::new(&CRC_32_ISO_HDLC);
const CRC_LEN: usize = 4;
const DELIMITER: u8 = 0;

#[derive(Debug, Clone, PartialEq)]
pub enum EncodeError {
    /// The postcard message is longer than `MAX_MESSAGE`.
    MessageTooLarge,
    /// The output buffer cannot hold the worst-case frame for this message.
    BufferTooSmall,
    /// postcard could not serialize the message.
    Serialize(postcard::Error),
}

impl fmt::Display for EncodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MessageTooLarge => write!(f, "message longer than {MAX_MESSAGE} bytes"),
            Self::BufferTooSmall => write!(f, "output buffer too small for the frame"),
            Self::Serialize(e) => write!(f, "serialize: {e}"),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum FrameError {
    /// More than `MAX_FRAME` bytes arrived without a delimiter.
    TooLong,
    /// The frame is not valid COBS.
    BadCobs,
    /// The frame is too short to hold a CRC.
    TooShort,
    /// The CRC does not match. The frame is dropped.
    BadCrc,
    /// The CRC is valid but the payload does not decode (for example an unknown tag).
    /// The caller ignores the frame and may log it at debug level.
    Decode(postcard::Error),
}

impl fmt::Display for FrameError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooLong => write!(f, "frame longer than {MAX_FRAME} bytes"),
            Self::BadCobs => write!(f, "invalid COBS"),
            Self::TooShort => write!(f, "frame too short"),
            Self::BadCrc => write!(f, "CRC mismatch"),
            Self::Decode(e) => write!(f, "decode: {e}"),
        }
    }
}

/// Encode `msg` as one frame, delimiter included, into `out`.
///
/// `out` must hold the worst case for the message (`len + len / 254 + 2` bytes of the
/// postcard message plus CRC); `MAX_FRAME` always suffices.
pub fn encode<'b, T: Serialize>(msg: &T, out: &'b mut [u8]) -> Result<&'b [u8], EncodeError> {
    let mut raw = [0u8; MAX_MESSAGE + CRC_LEN];
    let len = postcard::to_slice(msg, &mut raw[..MAX_MESSAGE])
        .map_err(|e| match e {
            postcard::Error::SerializeBufferFull => EncodeError::MessageTooLarge,
            other => EncodeError::Serialize(other),
        })?
        .len();
    let crc = CRC.checksum(&raw[..len]);
    raw[len..len + CRC_LEN].copy_from_slice(&crc.to_le_bytes());
    let total = len + CRC_LEN;

    // Worst case for the COBS output, plus the delimiter.
    if out.len() < cobs::max_encoding_length(total) + 1 {
        return Err(EncodeError::BufferTooSmall);
    }
    let written = cobs::try_encode(&raw[..total], out).map_err(|_| EncodeError::BufferTooSmall)?;
    out[written] = DELIMITER;
    Ok(&out[..=written])
}

/// A byte-fed frame decoder for one message type (`HostMessage` or `PanelMessage`).
///
/// Feed it every byte received. A `0x00` ends a frame and yields `Some(result)`; every other
/// byte yields `None`. A run longer than `MAX_FRAME` is discarded up to the next `0x00` and
/// reported once as `FrameError::TooLong`, so the decoder resynchronises on its own. Counting
/// dropped frames is up to the caller.
pub struct FrameDecoder<T> {
    buf: [u8; MAX_FRAME],
    len: usize,
    overflowed: bool,
    _message: PhantomData<fn() -> T>,
}

impl<T> Default for FrameDecoder<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T> FrameDecoder<T> {
    pub const fn new() -> Self {
        Self {
            buf: [0; MAX_FRAME],
            len: 0,
            overflowed: false,
            _message: PhantomData,
        }
    }
}

impl<T: DeserializeOwned> FrameDecoder<T> {
    pub fn push(&mut self, byte: u8) -> Option<Result<T, FrameError>> {
        if byte == DELIMITER {
            let overflowed = core::mem::take(&mut self.overflowed);
            let len = core::mem::take(&mut self.len);
            if overflowed {
                return Some(Err(FrameError::TooLong));
            }
            // Back-to-back delimiters carry no frame.
            if len == 0 {
                return None;
            }
            return Some(self.decode(len));
        }
        if self.overflowed {
            return None;
        }
        if self.len == MAX_FRAME {
            self.overflowed = true;
            self.len = 0;
            return None;
        }
        self.buf[self.len] = byte;
        self.len += 1;
        None
    }

    fn decode(&mut self, len: usize) -> Result<T, FrameError> {
        let decoded =
            cobs::decode_in_place(&mut self.buf[..len]).map_err(|_| FrameError::BadCobs)?;
        if decoded < CRC_LEN {
            return Err(FrameError::TooShort);
        }
        let (payload, crc) = self.buf[..decoded].split_at(decoded - CRC_LEN);
        let sent = u32::from_le_bytes([crc[0], crc[1], crc[2], crc[3]]);
        if CRC.checksum(payload) != sent {
            return Err(FrameError::BadCrc);
        }
        postcard::from_bytes(payload).map_err(FrameError::Decode)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{HostMessage, PanelMessage};

    fn feed<T: DeserializeOwned>(
        decoder: &mut FrameDecoder<T>,
        bytes: &[u8],
    ) -> std::vec::Vec<Result<T, FrameError>> {
        bytes.iter().filter_map(|&b| decoder.push(b)).collect()
    }

    /// A frame around arbitrary payload bytes and an arbitrary CRC.
    fn raw_frame(payload: &[u8], crc: u32) -> std::vec::Vec<u8> {
        let mut raw = payload.to_vec();
        raw.extend_from_slice(&crc.to_le_bytes());
        let mut out = std::vec![0u8; cobs::max_encoding_length(raw.len()) + 1];
        let n = cobs::encode(&raw, &mut out);
        out[n] = 0;
        out.truncate(n + 1);
        out
    }

    fn payload_of<T: Serialize>(msg: &T) -> std::vec::Vec<u8> {
        let mut buf = [0u8; 512];
        postcard::to_slice(msg, &mut buf).unwrap().to_vec()
    }

    fn ping() -> HostMessage {
        HostMessage::Ping { nonce: 0x1234 }
    }

    fn encoded(msg: &HostMessage) -> std::vec::Vec<u8> {
        let mut out = [0u8; MAX_FRAME];
        encode(msg, &mut out).unwrap().to_vec()
    }

    #[test]
    fn a_frame_ends_in_exactly_one_delimiter() {
        let frame = encoded(&ping());
        assert_eq!(frame.last(), Some(&0));
        assert!(!frame[..frame.len() - 1].contains(&0));
    }

    #[test]
    fn a_corrupted_crc_is_rejected() {
        let payload = payload_of(&ping());
        let good = CRC.checksum(&payload);
        let mut decoder = FrameDecoder::<HostMessage>::new();
        let results = feed(&mut decoder, &raw_frame(&payload, good ^ 1));
        assert_eq!(results, [Err(FrameError::BadCrc)]);
        // The same payload with the right CRC is accepted.
        let results = feed(&mut decoder, &raw_frame(&payload, good));
        assert_eq!(results, [Ok(ping())]);
    }

    #[test]
    fn any_single_corrupted_byte_is_rejected() {
        let frame = encoded(&ping());
        for i in 0..frame.len() - 1 {
            let mut bad = frame.clone();
            bad[i] ^= 0x5A;
            if bad[i] == 0 {
                continue;
            }
            let mut decoder = FrameDecoder::<HostMessage>::new();
            let results = feed(&mut decoder, &bad);
            assert!(
                matches!(results.as_slice(), [Err(_)]),
                "byte {i} corrupted: {results:?}"
            );
        }
    }

    #[test]
    fn an_oversize_message_is_refused_at_encode() {
        // 300 payload bytes plus a two-byte length: well over MAX_MESSAGE.
        let big = std::vec![7u8; 300];
        let mut out = [0u8; 512];
        assert_eq!(encode(&big, &mut out), Err(EncodeError::MessageTooLarge));
    }

    #[test]
    fn a_message_of_exactly_max_message_is_accepted() {
        // A length of 254 or more takes a two-byte varint, so this is exactly MAX_MESSAGE.
        let body = std::vec![7u8; MAX_MESSAGE - 2];
        assert_eq!(payload_of(&body).len(), MAX_MESSAGE);
        let mut out = [0u8; MAX_FRAME];
        let frame = encode(&body, &mut out).unwrap();
        assert!(frame.len() <= MAX_FRAME);
        let mut decoder = FrameDecoder::<std::vec::Vec<u8>>::new();
        let results = feed(&mut decoder, frame);
        assert_eq!(results, [Ok(body)]);
    }

    #[test]
    fn a_small_output_buffer_is_refused() {
        let mut out = [0u8; 4];
        assert_eq!(encode(&ping(), &mut out), Err(EncodeError::BufferTooSmall));
    }

    #[test]
    fn the_decoder_resyncs_after_garbage() {
        let mut decoder = FrameDecoder::<HostMessage>::new();
        let mut stream = std::vec![0x05, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x00];
        stream.extend(encoded(&ping()));
        let results = feed(&mut decoder, &stream);
        assert_eq!(results.len(), 2);
        assert!(results[0].is_err());
        assert_eq!(results[1], Ok(ping()));
    }

    #[test]
    fn a_lost_delimiter_costs_two_frames_but_not_the_third() {
        let mut decoder = FrameDecoder::<HostMessage>::new();
        // A frame that lost its delimiter runs into the next one: both are lost.
        let mut stream = encoded(&ping());
        stream.pop();
        stream.extend(encoded(&ping()));
        stream.extend(encoded(&HostMessage::Reset));
        let results = feed(&mut decoder, &stream);
        assert_eq!(results.len(), 2);
        assert!(results[0].is_err());
        assert_eq!(results[1], Ok(HostMessage::Reset));
    }

    #[test]
    fn the_decoder_resyncs_after_an_overlong_run() {
        let mut decoder = FrameDecoder::<HostMessage>::new();
        let mut stream = std::vec![0x42u8; MAX_FRAME * 2];
        stream.push(0);
        stream.extend(encoded(&ping()));
        let results = feed(&mut decoder, &stream);
        assert_eq!(results, [Err(FrameError::TooLong), Ok(ping())]);
    }

    #[test]
    fn a_run_of_exactly_max_frame_is_not_too_long() {
        let mut decoder = FrameDecoder::<HostMessage>::new();
        let mut stream = std::vec![0x42u8; MAX_FRAME];
        stream.push(0);
        let results = feed(&mut decoder, &stream);
        assert_eq!(results.len(), 1);
        assert_ne!(results[0], Err(FrameError::TooLong));

        let mut stream = std::vec![0x42u8; MAX_FRAME + 1];
        stream.push(0);
        let results = feed(&mut decoder, &stream);
        assert_eq!(results, [Err(FrameError::TooLong)]);
    }

    #[test]
    fn two_frames_back_to_back_in_one_buffer() {
        let mut decoder = FrameDecoder::<HostMessage>::new();
        let mut stream = encoded(&ping());
        stream.extend(encoded(&HostMessage::EnterBootloader));
        let results = feed(&mut decoder, &stream);
        assert_eq!(results, [Ok(ping()), Ok(HostMessage::EnterBootloader)]);
    }

    #[test]
    fn extra_delimiters_between_frames_are_ignored() {
        let mut decoder = FrameDecoder::<HostMessage>::new();
        let mut stream = std::vec![0, 0];
        stream.extend(encoded(&ping()));
        stream.extend([0, 0]);
        let results = feed(&mut decoder, &stream);
        assert_eq!(results, [Ok(ping())]);
    }

    #[test]
    fn an_unknown_tag_with_a_valid_crc_is_a_decode_error() {
        // Tag 0x7F is no HostMessage variant.
        let payload = [0x7F, 0x01, 0x02];
        let mut decoder = FrameDecoder::<HostMessage>::new();
        let results = feed(&mut decoder, &raw_frame(&payload, CRC.checksum(&payload)));
        assert!(matches!(results.as_slice(), [Err(FrameError::Decode(_))]));
        // And the decoder carries on.
        assert_eq!(feed(&mut decoder, &encoded(&ping())), [Ok(ping())]);
    }

    #[test]
    fn a_frame_too_short_for_a_crc_is_rejected() {
        let mut decoder = FrameDecoder::<HostMessage>::new();
        // COBS of two bytes: code 3, then the bytes.
        let results = feed(&mut decoder, &[3, 1, 2, 0]);
        assert_eq!(results, [Err(FrameError::TooShort)]);
    }

    #[test]
    fn a_host_frame_does_not_pass_as_a_panel_message_silently() {
        // The two directions use different enums: a Reset (tag 2) is no PanelMessage.
        let mut decoder = FrameDecoder::<PanelMessage>::new();
        let results = feed(&mut decoder, &encoded(&HostMessage::Reset));
        assert!(matches!(results.as_slice(), [Err(FrameError::Decode(_))]));
    }
}
