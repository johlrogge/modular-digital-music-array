# ADR-023: Panel protocol — hardware panels get models over a framed byte stream

## Status

Proposed, 2026-12-05. Version 1, written from scratch because draft 2 was lost. Slice S0 of the Pico panel plan.

- **Builds on:** ADR-017 (every playback event names a deck, §3.13 as amended 2026-12-05), ADR-028 (output health), ADR-044 (capture status).
- **Numbering:** 023 fills the existing gap (022 → 026).
- **Still Proposed, 2026-12-21:** the 101 does not exist yet. Both an ESP32-C3 and a Pico (RP2040) were discussed as its base. For now Joakim leans towards the Pico, built with Embassy. The hardware is open: it is undecided whether the Pico panel and the 101 are one device. The ESP32-C3, UART and TCP parts below stay for a possible ESP32 101; the decisions are not rewritten.

## Context

- **Two panels are planned:**
  - a Raspberry Pi Pico (RP2040, Embassy) with a 400×240 1 bpp Sharp Memory LCD and NeoPixels, linked over USB-CDC; a rotary encoder (PEC11R with push) and key switches (Cherry MX or Kailh Choc) come later;
  - the "MDMA 101", an ESP32-C3 control panel (encoder, buttons, display), linked over UART or TCP.
- **Both should speak one protocol** through a shared `no_std` component, `components/panel_protocol`.
- **A node-side bridge, `projects/mdma-panel`,** subscribes to `playback/` events, resyncs with GetTransport, reads metadata, polls capture status (ADR-044 has request/response only) and talks to the panels.
- **Constraints:**
  - MCUs have kilobytes of RAM and no heap.
  - UART can corrupt bytes or lose them; USB-CDC does neither.
  - Panels are hot-plugged and reboot independently of the node.

## Decision

1. **A transport-agnostic byte stream.**
   - Each frame is `COBS(postcard(message) ‖ CRC-32)` followed by a `0x00` delimiter. The CRC is CRC-32/ISO-HDLC over the postcard bytes, stored little-endian.
   - **The CRC is always present, on every transport.** UART needs it, because a flipped bit could otherwise decode as a valid Input. One code path is simpler than a per-transport exception. Four bytes per frame cost nothing.
   - **The maximum postcard message is 256 bytes.** A decoded frame is at most 260 bytes, and the receive buffer is 272.
   - A run of more than 272 bytes without a delimiter is discarded up to the next `0x00`. A frame with a bad CRC is dropped and counted.
   - `panel_protocol` provides `encode(&msg, &mut [u8]) -> Result<&[u8]>` and a byte-fed `FrameDecoder`. It depends on `serde`, `postcard`, `heapless`, `cobs` and `crc`, all without default features.
   - **The CRC is checked before the payload is deserialized,** with `crc` directly rather than postcard's CRC flavour. The flavour only checks after deserializing, so it could not tell a bad CRC (dropped and counted) from a valid frame that does not decode (ignored, item 2 of Versioning).
2. **Versioning.**
   - Hello carries `protocol: u16` (1 for this ADR). Welcome answers with the version both sides will speak, `min(host, panel)`. If the panel is older than the host supports, the host sends Refuse.
   - Message enums are **append-only, and only by whole variants.** A shipped variant's fields never change, because postcard is not self-describing. A new shape is a new variant together with a protocol bump.
   - A frame whose CRC is valid but which does not decode (for example an unknown tag) is ignored and logged at debug level.
3. **Handshake.**
   - When the host opens a link, it sends `Reset`. A panel drops all state on `Reset`, at boot, and after a link loss (item 5). It then sends `Hello { protocol, name, caps }` once a second until it receives Welcome or Refuse.
   - The panel ignores models until it has been welcomed.
   - A Hello that arrives in the middle of a session means the panel restarted: the host welcomes it again.
4. **The panel is stateless across reconnects.** After every Welcome the host sends the full state: NowPlaying for every deck the node has, Leds and RecordingStatus.
5. **Liveness.**
   - The host sends `Ping { nonce }` every second, and the panel answers `Pong { nonce }`.
   - After 3 s of silence the host closes the link, then reopens it when the device reappears (USB hotplug via `/dev/serial/by-id`) or a TCP peer reconnects.
   - After 3 s without any host frame the panel shows "no host", turns its LEDs off and goes back to sending Hello.
6. **The host sends models, not pixels.** The panel lays out, renders and maps semantics to colours.
   - **Position.** NowPlaying anchors the position. Position updates it on each PositionUpdate event. While the deck plays, the panel interpolates locally and clamps to the duration.
   - **Times** are `u32` milliseconds; the host saturates its `u64` values to fit.
   - **LEDs.** `Leds` carries one semantic state, and the host resolves conflicts with a fixed priority: OutputFault (ADR-028 Stalled or Absent) > Recording > Playing > Paused > Off. Off means nothing is playing.
   - **Recording status.** The bridge polls the capture status every 2 s.
   - **Back-pressure.** The host never blocks on a slow panel. It coalesces pending models so that only the latest per deck and per kind is kept, because a model replaces the previous one.
7. **The deck is always explicit (ADR-017).** A single-deck node still says A. `panel_protocol` has its own `Deck { A, B }`, which grows only by appending (ADR-017 §5). A panel shows the decks it has room for.
8. **Strings.**
   - UTF-8 in `heapless::String<N>`, with the limits below.
   - The host truncates with one function, `panel_protocol::truncated::<N>(&str)`:
     - text that fits is kept verbatim;
     - otherwise it cuts at a char boundary to N−3 bytes and appends "…" (U+2026);
     - control characters become spaces.
   - The panel renders what its font supports and draws a placeholder glyph for the rest.
9. **Inputs only report what happened.**
   - Encoder steps are detents accumulated since the last report, saturating at i8 and sent at most every 10 ms.
   - An encoder's push switch is a Button. Ids index the counts declared in `Caps`, and the host ignores ids out of range.
   - What an input means (a keymap) lives in the bridge. A panel never names a command.
10. **Security.**
    - USB and UART are local physical links. Device nodes are owned by root and the `mdma` group.
    - The TCP listener (for the 101) binds to `127.0.0.1` by default. A LAN address needs an explicit opt-in (`--listen <addr>`). That is no wider than the gateway's port 5555 today, and v1 has no authentication.
    - A panel can cause nothing beyond what Input, Log and Pong can express.
    - The host sends `EnterBootloader` only on an explicit operator command, never on its own. A panel without a bootloader path ignores it.

### Messages (v1)

    pub const PROTOCOL: u16 = 1;
    pub const MAX_MESSAGE: usize = 256;
    pub const MAX_FRAME: usize = 272;

    // Host -> panel. Append variants only.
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
    pub enum RefuseReason { UnsupportedProtocol { min: u16, max: u16 }, Busy }
    pub enum Deck { A, B }
    pub enum DeckState { Idle, Loaded { transport: Transport, track: Track } }
    pub enum Transport { Playing, Paused, Stopped }
    pub struct Track {
        pub title: heapless::String<96>,
        pub artist: heapless::String<64>,
        pub position_ms: u32,
        pub duration_ms: u32,
        pub bpm: Option<CentiBpm>,
        pub key: Option<Key>,
    }
    pub struct CentiBpm(pub u32);            // BPM × 100, as music_primitives::Bpm
    pub struct Key { pub pitch: PitchClass, pub mode: Mode }
    pub enum PitchClass { C, Cs, D, Ds, E, F, Fs, G, Gs, A, As, B }
    pub enum Mode { Major, Minor }
    pub enum LedState { Off, Playing, Paused, OutputFault, Recording }
    pub enum RecordingStatus { Idle, Recording { elapsed_ms: u32, clips: u32 } }

    // Panel -> host. Append variants only.
    pub enum PanelMessage {
        Hello(Hello),
        Input(Input),
        Log { level: LogLevel, text: heapless::String<96> },
        Pong { nonce: u16 },
    }
    pub struct Hello { pub protocol: u16, pub name: heapless::String<24>, pub caps: Caps }
    pub struct Caps {
        pub display: Option<Display>,
        pub leds: u8,
        pub encoders: u8,
        pub buttons: u8,
    }
    pub struct Display { pub width: u16, pub height: u16, pub depth: PixelDepth }
    pub enum PixelDepth { Mono1, Grey4, Rgb565, Rgb888 }
    pub enum Input {
        Encoder { id: u8, steps: i8 },
        Button { id: u8, edge: Edge },
    }
    pub enum Edge { Pressed, Released }
    pub enum LogLevel { Error, Warn, Info, Debug }

Every type derives `Serialize`, `Deserialize`, `Debug`, `Clone` and `PartialEq`. The bridge converts from `playback_primitives::Deck` and `music_primitives::{Bpm, Key}` with `From`. These mirrors exist because those crates need std.

## Alternatives considered

- **JSON lines.** Rejected. A parser and buffers big enough for the worst-case line are heavy on an RP2040, there is no integrity check, and no type is shared with the host.
- **Host-rendered bitmaps.** Rejected:
  - a 12 KB frame per update over UART is slow;
  - every panel's layout would live on the node;
  - local interpolation and per-panel fonts would be lost;
  - an iPod-style 101 needs local UI responsiveness.
- **MIDI.** Rejected: 7-bit data, no strings without SysEx, and no capability handshake. It fits a future controller mapping, not now-playing models.
- **nng on the MCU.** Rejected: there is no `no_std` implementation, and it does not run over USB-CDC or UART. The bridge is the NNG boundary.

## Consequences

- One `no_std` component, `panel_protocol`, is shared by the node and both firmwares. `firmware/pico-panel` path-depends on it outside the Cargo workspace.
- **Panels need no node knowledge.** New playback facts reach a panel only when the bridge maps them into a model.
- **Changes cost a protocol bump.** A changed shape is a new variant plus a version bump. Older panels keep working at the version agreed at Welcome.
- **Reconnects are cheap and idempotent:** Reset, Hello, Welcome, then the full state. Worst-case recovery is about 3 s, after a missed Reset.
- **v1 has no authentication on TCP,** so a LAN opt-in trusts the LAN, as the gateway already does.
- **A third deck needs panels updated first.** Old panels fail to decode a frame that names it and ignore the frame.
- **Tests:** round trips for every variant, golden byte vectors per variant (to freeze the wire), CRC and oversize rejection, `FrameDecoder` resync after garbage, and boundary cases for `truncated`.

## Related

- ADR-017 §3.13 and §5, ADR-028 §3–4, ADR-044 §1.
- The Pico panel plan (slices S0–S7) and the MDMA 101 control panel.
