//! The v1 message types of ADR-023. Enums are append-only, and only by whole variants: a
//! shipped variant's fields never change, because postcard is not self-describing.

use heapless::String;
use serde::{Deserialize, Serialize};

/// Host to panel.
// No heap on the panels, and the wire shape is fixed by the ADR: boxing is not an option.
#[allow(clippy::large_enum_variant)]
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub enum HostMessage {
    Welcome { protocol: u16 },
    Refuse { reason: RefuseReason },
    Reset,
    NowPlaying { deck: Deck, state: DeckState },
    Position { deck: Deck, position_ms: u32 },
    Leds { state: LedState },
    Recording(RecordingStatus),
    Ping { nonce: u16 },
    EnterBootloader,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub enum RefuseReason {
    UnsupportedProtocol { min: u16, max: u16 },
    Busy,
}

/// Mirror of `playback_primitives::Deck`; the bridge converts with `From`.
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq)]
pub enum Deck {
    A,
    B,
}

// No heap on the panels, and the wire shape is fixed by the ADR: boxing is not an option.
#[allow(clippy::large_enum_variant)]
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub enum DeckState {
    Idle,
    Loaded { transport: Transport, track: Track },
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq)]
pub enum Transport {
    Playing,
    Paused,
    Stopped,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct Track {
    pub title: String<96>,
    pub artist: String<64>,
    pub position_ms: u32,
    pub duration_ms: u32,
    pub bpm: Option<CentiBpm>,
    pub key: Option<Key>,
}

/// BPM × 100, as `music_primitives::Bpm`; the bridge converts with `From`.
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq)]
pub struct CentiBpm(pub u32);

/// Mirror of `music_primitives::Key`; the bridge converts with `From`.
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq)]
pub struct Key {
    pub pitch: PitchClass,
    pub mode: Mode,
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq)]
pub enum PitchClass {
    C,
    Cs,
    D,
    Ds,
    E,
    F,
    Fs,
    G,
    Gs,
    A,
    As,
    B,
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq)]
pub enum Mode {
    Major,
    Minor,
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq)]
pub enum LedState {
    Off,
    Playing,
    Paused,
    OutputFault,
    Recording,
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq)]
pub enum RecordingStatus {
    Idle,
    Recording { elapsed_ms: u32, clips: u32 },
}

/// Panel to host.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub enum PanelMessage {
    Hello(Hello),
    Input(Input),
    Log { level: LogLevel, text: String<96> },
    Pong { nonce: u16 },
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct Hello {
    pub protocol: u16,
    pub name: String<24>,
    pub caps: Caps,
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq)]
pub struct Caps {
    pub display: Option<Display>,
    pub leds: u8,
    pub encoders: u8,
    pub buttons: u8,
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq)]
pub struct Display {
    pub width: u16,
    pub height: u16,
    pub depth: PixelDepth,
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq)]
pub enum PixelDepth {
    Mono1,
    Grey4,
    Rgb565,
    Rgb888,
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq)]
pub enum Input {
    Encoder { id: u8, steps: i8 },
    Button { id: u8, edge: Edge },
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq)]
pub enum Edge {
    Pressed,
    Released,
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq)]
pub enum LogLevel {
    Error,
    Warn,
    Info,
    Debug,
}
