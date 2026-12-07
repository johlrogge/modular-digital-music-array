//! The capture source's protocol (#177, ADR-044): recording a live input on the node as WAV
//! parts. A session is started, watched and stopped; it runs on the node without the client.
//!
//! [`CaptureRequest`] and [`CaptureResponse`] are tagged `op`, like the devices and recordings
//! requests: the envelope they travel in (`SourceRequest::Capture`) is already tagged `type`.
//!
//! Pure types. What the words mean (the 2 GiB floor, the repack of 24-in-32 samples) is the
//! recording side's: `capture_session`.

use serde::{Deserialize, Serialize};
use std::fmt;
use std::num::NonZeroU32;
use std::str::FromStr;
use storage_primitives::ByteSize;
use thiserror::Error;

/// The longest input or session name accepted: a node name is short, and a name is a path part.
const MAX_NAME: usize = 200;

/// Why a string is not an input name.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum InputNameError {
    #[error("an input name is empty")]
    Empty,
    #[error("an input name has no control characters and at most {MAX_NAME} characters")]
    Invalid,
}

/// The name of a capture input, as the node lists it (`mdma recordings record inputs`).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct InputName(String);

impl InputName {
    pub fn new(name: impl Into<String>) -> Result<Self, InputNameError> {
        let name = name.into();
        if name.trim().is_empty() {
            return Err(InputNameError::Empty);
        }
        if name.chars().count() > MAX_NAME || name.chars().any(char::is_control) {
            return Err(InputNameError::Invalid);
        }
        Ok(Self(name))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for InputName {
    type Error = InputNameError;
    fn try_from(name: String) -> Result<Self, Self::Error> {
        Self::new(name)
    }
}

impl From<InputName> for String {
    fn from(name: InputName) -> Self {
        name.0
    }
}

impl FromStr for InputName {
    type Err = InputNameError;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::new(s)
    }
}

impl fmt::Display for InputName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// Why a string is not a session id.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("invalid session id {0:?}: use letters, digits, '-', '_' and '.', not starting with '.'")]
pub struct SessionIdError(String);

/// The name of a session: its directory in the spool and the prefix of its parts. The rule is
/// the one of `wav_parts`' session names.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct SessionId(String);

impl SessionId {
    pub fn new(id: impl Into<String>) -> Result<Self, SessionIdError> {
        let id = id.into();
        let valid = !id.is_empty()
            && id.len() <= MAX_NAME
            && !id.starts_with('.')
            && id
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
        if valid {
            Ok(Self(id))
        } else {
            Err(SessionIdError(id))
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for SessionId {
    type Error = SessionIdError;
    fn try_from(id: String) -> Result<Self, Self::Error> {
        Self::new(id)
    }
}

impl From<SessionId> for String {
    fn from(id: SessionId) -> Self {
        id.0
    }
}

impl FromStr for SessionId {
    type Err = SessionIdError;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::new(s)
    }
}

impl fmt::Display for SessionId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// Why a number is not a supported depth.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("{0} bits is not supported: use 16, 24 or 32")]
pub struct SampleBitsError(String);

/// The depth of the recorded samples. A number on the wire (`24`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "u16", into = "u16")]
pub enum SampleBits {
    B16,
    B24,
    B32,
}

impl SampleBits {
    pub const ALL: [SampleBits; 3] = [SampleBits::B16, SampleBits::B24, SampleBits::B32];

    pub fn bits(self) -> u16 {
        match self {
            SampleBits::B16 => 16,
            SampleBits::B24 => 24,
            SampleBits::B32 => 32,
        }
    }

    /// Bytes of one sample in the recorded file.
    pub fn bytes(self) -> u16 {
        self.bits() / 8
    }
}

impl TryFrom<u16> for SampleBits {
    type Error = SampleBitsError;
    fn try_from(bits: u16) -> Result<Self, Self::Error> {
        match bits {
            16 => Ok(SampleBits::B16),
            24 => Ok(SampleBits::B24),
            32 => Ok(SampleBits::B32),
            other => Err(SampleBitsError(other.to_string())),
        }
    }
}

impl From<SampleBits> for u16 {
    fn from(bits: SampleBits) -> Self {
        bits.bits()
    }
}

impl FromStr for SampleBits {
    type Err = SampleBitsError;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        s.parse::<u16>()
            .map_err(|_| SampleBitsError(s.to_string()))
            .and_then(Self::try_from)
    }
}

impl fmt::Display for SampleBits {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.bits().fmt(f)
    }
}

/// How a device lays out one sample, as it offers it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SampleFormat {
    /// 16-bit signed little-endian.
    #[serde(rename = "s16le")]
    S16Le,
    /// 24-bit signed little-endian in 3 bytes.
    #[serde(rename = "s24le")]
    S24Le,
    /// 24-bit signed little-endian in the low 3 bytes of 4.
    #[serde(rename = "s24_32le")]
    S24In32Le,
    /// 32-bit signed little-endian.
    #[serde(rename = "s32le")]
    S32Le,
    /// 32-bit float: not recorded (the file is integer PCM).
    #[serde(rename = "f32le")]
    F32Le,
    /// Anything else a device offers (big-endian, 8-bit, 64-bit float...): not recorded.
    #[serde(other)]
    Other,
}

impl SampleFormat {
    /// Bytes of one sample as the device delivers it, if it is a format that can be recorded.
    pub fn device_bytes(self) -> Option<u16> {
        match self {
            SampleFormat::S16Le => Some(2),
            SampleFormat::S24Le => Some(3),
            SampleFormat::S24In32Le | SampleFormat::S32Le => Some(4),
            SampleFormat::F32Le | SampleFormat::Other => None,
        }
    }

    /// The depth the recorded file has when recording this format, if it can be recorded.
    pub fn bits(self) -> Option<SampleBits> {
        match self {
            SampleFormat::S16Le => Some(SampleBits::B16),
            SampleFormat::S24Le | SampleFormat::S24In32Le => Some(SampleBits::B24),
            SampleFormat::S32Le => Some(SampleBits::B32),
            SampleFormat::F32Le | SampleFormat::Other => None,
        }
    }
}

/// What a device offers: every rate with every format.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Offered {
    pub rates: Vec<u32>,
    pub formats: Vec<SampleFormat>,
}

/// A capture input of the node.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InputInfo {
    pub name: InputName,
    /// What the user knows it as (`Tascam DR-40X`).
    pub description: String,
    pub channels: u16,
    pub offered: Offered,
}

/// The shape of a recorded session's audio.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct StreamFormat {
    pub rate: NonZeroU32,
    pub channels: u16,
    pub bits: SampleBits,
}

/// Whether the capture device's own clock was the graph's clock all along: the recording is
/// bit-exact only if nothing resampled between the device and the file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "verdict", rename_all = "snake_case")]
pub enum ClockVerdict {
    /// Before the first buffer.
    Unknown,
    /// The graph ran on the capture device's clock at the recorded rate. `driver` is the
    /// node that drove it, for the reader.
    BitExact { driver: String },
    /// Another clock drove the graph, or at another rate.
    NotBitExact { driver: String, graph_rate: u32 },
}

impl ClockVerdict {
    pub fn is_not_exact(&self) -> bool {
        matches!(self, ClockVerdict::NotBitExact { .. })
    }
}

/// Why a session ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StopReason {
    Requested,
    /// The free space fell to the floor.
    DiskFull,
    DeviceLost,
    WriteFailed,
}

/// A session that is running.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RecordingProgress {
    pub session: SessionId,
    pub device: InputName,
    pub format: StreamFormat,
    /// Frames written to the parts.
    pub frames: u64,
    /// The number of the part being written (from 1).
    pub part: u32,
    pub parts: u32,
    /// Free space where the parts go, as last checked.
    pub free: ByteSize,
    /// Frames the writer could not take in time, and lost.
    pub dropped_frames: u64,
    /// The highest level of each channel so far, linear: 1.0 is full scale.
    pub peaks: Vec<f32>,
    /// Samples at full scale.
    pub clips: u64,
    pub clock: ClockVerdict,
}

/// A session that ended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionSummary {
    pub session: SessionId,
    pub device: InputName,
    pub format: StreamFormat,
    pub frames: u64,
    pub parts: u32,
    pub dropped_frames: u64,
    pub clips: u64,
    pub end: StopReason,
    /// The graph was off the device's clock at some time: the recording is not bit-exact.
    pub ever_not_exact: bool,
}

/// Where the capture source is.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum CaptureStatus {
    /// Nothing is recording; `last` is the session that ended since the source started, if any.
    Idle {
        last: Option<SessionSummary>,
    },
    Recording(RecordingProgress),
}

/// Requests to the capture source (`SourceRequest::Capture`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op")]
pub enum CaptureRequest {
    /// Start a session. Without a `device` the node's only input; without a `rate` the highest
    /// the device offers up to 96 kHz; without `bits` the deepest it offers. Answered with
    /// `CaptureResponse::Status` once the stream runs, or an `Error`.
    Start {
        #[serde(default)]
        device: Option<InputName>,
        #[serde(default)]
        rate: Option<NonZeroU32>,
        #[serde(default)]
        bits: Option<SampleBits>,
    },
    /// End the session: what the writer holds is written first. Answered with
    /// `CaptureResponse::Stopped`.
    Stop,
    /// Answered with `CaptureResponse::Status`.
    Status,
    /// The inputs the node can record. Answered with `CaptureResponse::Inputs`.
    Inputs,
}

/// Answers to a [`CaptureRequest`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op")]
pub enum CaptureResponse {
    /// `lines` are the words for the status, as `mdma recordings record status` prints them (the
    /// source words them, so every client says the same; an answer of an older source has none).
    Status {
        status: CaptureStatus,
        #[serde(default)]
        lines: Vec<String>,
    },
    /// `lines` are the words for the session that ended, as `record stop` prints them.
    Stopped {
        summary: SessionSummary,
        #[serde(default)]
        lines: Vec<String>,
    },
    Inputs {
        inputs: Vec<InputInfo>,
    },
    Error {
        error: CaptureError,
    },
}

/// Why a request was refused or failed.
#[derive(Debug, Clone, PartialEq, Eq, Error, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CaptureError {
    #[error("a session is already recording")]
    AlreadyRecording,
    #[error("nothing is recording")]
    NotRecording,
    #[error("the node has no capture input")]
    NoInput,
    #[error("the node has several capture inputs, name one with --device: {}", names_text(.names))]
    SeveralInputs { names: Vec<InputName> },
    #[error("no capture input called {name}")]
    NoSuchInput { name: InputName },
    #[error("unsupported format: {message}")]
    UnsupportedFormat { message: String },
    #[error("not enough free space: {free} free, {needed} needed to start")]
    NotEnoughSpace { free: ByteSize, needed: ByteSize },
    /// The capture device is also a playback sink, and it is open at another rate: a recording
    /// at `rate` would have the graph run on the wrong clock (ADR-044 §7, until S2c).
    #[error(
        "cannot record at {rate} Hz: the device's playback sink {sink} is open at {sink_rate} Hz; \
         stop playback on it first"
    )]
    SinkAtOtherRate {
        sink: String,
        sink_rate: u32,
        rate: u32,
    },
    #[error("capture failed: {message}")]
    Failed { message: String },
}

impl CaptureError {
    /// A failure in the words of `error`.
    pub fn failed(error: impl fmt::Display) -> Self {
        CaptureError::Failed {
            message: error.to_string(),
        }
    }
}

fn names_text(names: &[InputName]) -> String {
    names
        .iter()
        .map(InputName::as_str)
        .collect::<Vec<_>>()
        .join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;
    use serde_json::json;

    fn name(text: &str) -> InputName {
        text.parse().unwrap()
    }

    fn format() -> StreamFormat {
        StreamFormat {
            rate: NonZeroU32::new(48_000).unwrap(),
            channels: 2,
            bits: SampleBits::B24,
        }
    }

    #[test]
    fn an_input_name_is_text_without_control_characters() {
        assert_eq!(
            name("alsa_input.usb-TASCAM").as_str(),
            "alsa_input.usb-TASCAM"
        );
        assert_eq!("".parse::<InputName>(), Err(InputNameError::Empty));
        assert_eq!("  ".parse::<InputName>(), Err(InputNameError::Empty));
        assert_eq!("a\nb".parse::<InputName>(), Err(InputNameError::Invalid));
        assert!(serde_json::from_value::<InputName>(json!("")).is_err());
        assert_eq!(serde_json::to_value(name("x")).unwrap(), json!("x"));
    }

    #[test]
    fn a_session_id_is_a_safe_file_name() {
        assert!(SessionId::new("20261205T101500Z").is_ok());
        for bad in ["", ".hidden", "a/b", "a b", ".."] {
            assert!(SessionId::new(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn the_depth_is_a_number_on_the_wire_and_only_16_24_or_32() {
        assert_eq!(serde_json::to_value(SampleBits::B24).unwrap(), json!(24));
        assert_eq!(
            serde_json::from_value::<SampleBits>(json!(16)).unwrap(),
            SampleBits::B16
        );
        assert!(serde_json::from_value::<SampleBits>(json!(20)).is_err());
        assert_eq!("32".parse::<SampleBits>().unwrap(), SampleBits::B32);
        assert!("20".parse::<SampleBits>().is_err());
        assert!("deep".parse::<SampleBits>().is_err());
        assert_eq!(SampleBits::B24.bytes(), 3);
    }

    #[test]
    fn a_start_request_has_every_field_optional() {
        let bare: CaptureRequest = serde_json::from_value(json!({"op": "Start"})).unwrap();
        assert_eq!(
            bare,
            CaptureRequest::Start {
                device: None,
                rate: None,
                bits: None
            }
        );
        let full = CaptureRequest::Start {
            device: Some(name("tascam")),
            rate: NonZeroU32::new(96_000),
            bits: Some(SampleBits::B24),
        };
        assert_eq!(
            serde_json::to_value(&full).unwrap(),
            json!({"op": "Start", "device": "tascam", "rate": 96000, "bits": 24})
        );
        let back: CaptureRequest =
            serde_json::from_value(serde_json::to_value(&full).unwrap()).unwrap();
        assert_eq!(back, full);
        assert!(
            serde_json::from_value::<CaptureRequest>(json!({"op": "Start", "rate": 0})).is_err()
        );
    }

    #[test]
    fn the_other_requests_are_just_their_op() {
        for (request, op) in [
            (CaptureRequest::Stop, "Stop"),
            (CaptureRequest::Status, "Status"),
            (CaptureRequest::Inputs, "Inputs"),
        ] {
            assert_eq!(serde_json::to_value(&request).unwrap(), json!({ "op": op }));
        }
    }

    #[test]
    fn a_recording_status_is_flat_with_its_state_first() {
        let status = CaptureStatus::Recording(RecordingProgress {
            session: SessionId::new("s1").unwrap(),
            device: name("tascam"),
            format: format(),
            frames: 96_000,
            part: 1,
            parts: 1,
            free: ByteSize::new(1000),
            dropped_frames: 0,
            peaks: vec![0.5, 0.25],
            clips: 0,
            clock: ClockVerdict::BitExact {
                driver: "tascam".into(),
            },
        });
        let json = serde_json::to_value(CaptureResponse::Status {
            status: status.clone(),
            lines: vec!["Recording s1".into()],
        })
        .unwrap();
        assert_eq!(json["op"], "Status");
        assert_eq!(json["status"]["state"], "recording");
        assert_eq!(json["status"]["format"]["bits"], 24);
        assert_eq!(json["status"]["clock"]["verdict"], "bit_exact");
        assert_eq!(json["lines"], json!(["Recording s1"]));
        let back: CaptureResponse = serde_json::from_value(json).unwrap();
        assert_eq!(
            back,
            CaptureResponse::Status {
                status,
                lines: vec!["Recording s1".into()]
            }
        );
    }

    #[test]
    fn an_answer_of_a_source_from_before_lines_still_reads_with_none() {
        let status: CaptureResponse = serde_json::from_value(
            json!({"op": "Status", "status": {"state": "idle", "last": null}}),
        )
        .unwrap();
        assert_eq!(
            status,
            CaptureResponse::Status {
                status: CaptureStatus::Idle { last: None },
                lines: vec![]
            }
        );
        let summary = json!({
            "session": "s1", "device": "tascam",
            "format": {"rate": 48000, "channels": 2, "bits": 24},
            "frames": 10, "parts": 1, "dropped_frames": 0, "clips": 0,
            "end": "requested", "ever_not_exact": false
        });
        let stopped: CaptureResponse =
            serde_json::from_value(json!({"op": "Stopped", "summary": summary})).unwrap();
        assert!(matches!(
            stopped,
            CaptureResponse::Stopped { lines, .. } if lines.is_empty()
        ));
    }

    #[test]
    fn an_idle_status_may_carry_the_last_session() {
        let idle = CaptureStatus::Idle { last: None };
        assert_eq!(
            serde_json::to_value(&idle).unwrap(),
            json!({"state": "idle", "last": null})
        );
        let summary = SessionSummary {
            session: SessionId::new("s1").unwrap(),
            device: name("tascam"),
            format: format(),
            frames: 10,
            parts: 1,
            dropped_frames: 2,
            clips: 1,
            end: StopReason::DiskFull,
            ever_not_exact: true,
        };
        let status = CaptureStatus::Idle {
            last: Some(summary),
        };
        let json = serde_json::to_value(&status).unwrap();
        assert_eq!(json["last"]["end"], "disk_full");
        assert_eq!(
            serde_json::from_value::<CaptureStatus>(json).unwrap(),
            status
        );
    }

    #[test]
    fn a_sample_format_this_build_does_not_know_is_other() {
        let formats: Vec<SampleFormat> =
            serde_json::from_value(json!(["s16le", "s24_32le", "f64be"])).unwrap();
        assert_eq!(
            formats,
            [
                SampleFormat::S16Le,
                SampleFormat::S24In32Le,
                SampleFormat::Other
            ]
        );
        assert_eq!(SampleFormat::S24Le.bits(), Some(SampleBits::B24));
        assert_eq!(SampleFormat::S24In32Le.device_bytes(), Some(4));
        assert_eq!(SampleFormat::F32Le.bits(), None);
    }

    #[test]
    fn errors_roundtrip_and_read_as_sentences() {
        let error = CaptureError::NotEnoughSpace {
            free: ByteSize::new(1),
            needed: ByteSize::new(2),
        };
        let json = serde_json::to_value(&error).unwrap();
        assert_eq!(json["kind"], "not_enough_space");
        assert_eq!(serde_json::from_value::<CaptureError>(json).unwrap(), error);
        let busy = CaptureError::SinkAtOtherRate {
            sink: "alsa_output.dac".into(),
            sink_rate: 44_100,
            rate: 48_000,
        };
        let json = serde_json::to_value(&busy).unwrap();
        assert_eq!(json["kind"], "sink_at_other_rate");
        assert_eq!(serde_json::from_value::<CaptureError>(json).unwrap(), busy);
        assert_eq!(
            busy.to_string(),
            "cannot record at 48000 Hz: the device's playback sink alsa_output.dac is open at \
             44100 Hz; stop playback on it first"
        );
        let several = CaptureError::SeveralInputs {
            names: vec![name("a"), name("b")],
        };
        assert!(several.to_string().ends_with("--device: a, b"));
    }
}
