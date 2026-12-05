//! Round trips and golden frames for every variant.
//!
//! The golden frames FREEZE THE WIRE FORMAT. If one of them has to change, that is a protocol
//! break: it needs a new variant and a PROTOCOL bump (ADR-023 §2), never an edited vector.

use std::string::String as StdString;
use std::vec::Vec;

use heapless::String;

use crate::*;

fn s<const N: usize>(text: &str) -> String<N> {
    String::try_from(text).unwrap()
}

fn track() -> Track {
    Track {
        title: s("Strings of Life"),
        artist: s("Rhythim Is Rhythim"),
        position_ms: 61_000,
        duration_ms: 412_500,
        bpm: Some(CentiBpm(12_050)),
        key: Some(Key {
            pitch: PitchClass::Cs,
            mode: Mode::Minor,
        }),
    }
}

fn host_golden() -> Vec<(&'static str, HostMessage, &'static [u8])> {
    vec![
        (
            "welcome",
            HostMessage::Welcome { protocol: 1 },
            &[0x01, 0x06, 0x01, 0x69, 0x22, 0xde, 0x36, 0x00],
        ),
        (
            "refuse unsupported",
            HostMessage::Refuse {
                reason: RefuseReason::UnsupportedProtocol { min: 1, max: 2 },
            },
            &[0x02, 0x01, 0x07, 0x01, 0x02, 0x14, 0xe8, 0xed, 0x6e, 0x00],
        ),
        (
            "refuse busy",
            HostMessage::Refuse {
                reason: RefuseReason::Busy,
            },
            &[0x07, 0x01, 0x01, 0x28, 0x13, 0xc5, 0x2f, 0x00],
        ),
        (
            "reset",
            HostMessage::Reset,
            &[0x06, 0x02, 0xa1, 0x8e, 0x0c, 0x3c, 0x00],
        ),
        (
            "now playing idle",
            HostMessage::NowPlaying {
                deck: Deck::A,
                state: DeckState::Idle,
            },
            &[0x02, 0x03, 0x01, 0x05, 0x4b, 0x67, 0x07, 0xfd, 0x00],
        ),
        (
            "now playing loaded",
            HostMessage::NowPlaying {
                deck: Deck::B,
                state: DeckState::Loaded {
                    transport: Transport::Playing,
                    track: track(),
                },
            },
            &[
                0x04, 0x03, 0x01, 0x01, 0x34, 0x0f, 0x53, 0x74, 0x72, 0x69, 0x6e, 0x67, 0x73, 0x20,
                0x6f, 0x66, 0x20, 0x4c, 0x69, 0x66, 0x65, 0x12, 0x52, 0x68, 0x79, 0x74, 0x68, 0x69,
                0x6d, 0x20, 0x49, 0x73, 0x20, 0x52, 0x68, 0x79, 0x74, 0x68, 0x69, 0x6d, 0xc8, 0xdc,
                0x03, 0xd4, 0x96, 0x19, 0x01, 0x92, 0x5e, 0x01, 0x01, 0x01, 0x23, 0x4e, 0x92, 0x35,
                0x00,
            ],
        ),
        (
            "now playing loaded, no bpm or key",
            HostMessage::NowPlaying {
                deck: Deck::A,
                state: DeckState::Loaded {
                    transport: Transport::Stopped,
                    track: Track {
                        bpm: None,
                        key: None,
                        ..track()
                    },
                },
            },
            &[
                0x02, 0x03, 0x2c, 0x01, 0x02, 0x0f, 0x53, 0x74, 0x72, 0x69, 0x6e, 0x67, 0x73, 0x20,
                0x6f, 0x66, 0x20, 0x4c, 0x69, 0x66, 0x65, 0x12, 0x52, 0x68, 0x79, 0x74, 0x68, 0x69,
                0x6d, 0x20, 0x49, 0x73, 0x20, 0x52, 0x68, 0x79, 0x74, 0x68, 0x69, 0x6d, 0xc8, 0xdc,
                0x03, 0xd4, 0x96, 0x19, 0x01, 0x05, 0xf7, 0x21, 0x89, 0x04, 0x00,
            ],
        ),
        (
            "position",
            HostMessage::Position {
                deck: Deck::B,
                position_ms: 123_456,
            },
            &[
                0x0a, 0x04, 0x01, 0xc0, 0xc4, 0x07, 0x11, 0x27, 0x43, 0x2b, 0x00,
            ],
        ),
        (
            "leds",
            HostMessage::Leds {
                state: LedState::OutputFault,
            },
            &[0x03, 0x05, 0x03, 0x04, 0xb7, 0xa7, 0xa5, 0x00],
        ),
        (
            "recording idle",
            HostMessage::Recording(RecordingStatus::Idle),
            &[0x02, 0x06, 0x05, 0x79, 0xb5, 0x83, 0x17, 0x00],
        ),
        (
            "recording",
            HostMessage::Recording(RecordingStatus::Recording {
                elapsed_ms: 90_000,
                clips: 3,
            }),
            &[
                0x0b, 0x06, 0x01, 0x90, 0xbf, 0x05, 0x03, 0x78, 0x96, 0xc7, 0xcd, 0x00,
            ],
        ),
        (
            "ping",
            HostMessage::Ping { nonce: 0x1234 },
            &[0x08, 0x07, 0xb4, 0x24, 0xfa, 0x40, 0xa4, 0x46, 0x00],
        ),
        (
            "enter bootloader",
            HostMessage::EnterBootloader,
            &[0x06, 0x08, 0xbf, 0x67, 0xd9, 0xdc, 0x00],
        ),
    ]
}

fn panel_golden() -> Vec<(&'static str, PanelMessage, &'static [u8])> {
    vec![
        (
            "hello",
            PanelMessage::Hello(Hello {
                protocol: PROTOCOL,
                name: s("pico-panel"),
                caps: Caps {
                    display: Some(Display {
                        width: 400,
                        height: 240,
                        depth: PixelDepth::Mono1,
                    }),
                    leds: 8,
                    encoders: 1,
                    buttons: 4,
                },
            }),
            &[
                0x01, 0x12, 0x01, 0x0a, 0x70, 0x69, 0x63, 0x6f, 0x2d, 0x70, 0x61, 0x6e, 0x65, 0x6c,
                0x01, 0x90, 0x03, 0xf0, 0x01, 0x08, 0x08, 0x01, 0x04, 0x04, 0xb6, 0x4a, 0xc7, 0x00,
            ],
        ),
        (
            "hello without display",
            PanelMessage::Hello(Hello {
                protocol: PROTOCOL,
                name: s("101"),
                caps: Caps {
                    display: None,
                    leds: 0,
                    encoders: 1,
                    buttons: 2,
                },
            }),
            &[
                0x01, 0x06, 0x01, 0x03, 0x31, 0x30, 0x31, 0x01, 0x07, 0x01, 0x02, 0xc6, 0x13, 0x44,
                0x1b, 0x00,
            ],
        ),
        (
            "input encoder",
            PanelMessage::Input(Input::Encoder { id: 0, steps: -3 }),
            &[0x02, 0x01, 0x01, 0x06, 0xfd, 0xd8, 0x36, 0xf4, 0x5a, 0x00],
        ),
        (
            "input button",
            PanelMessage::Input(Input::Button {
                id: 2,
                edge: Edge::Released,
            }),
            &[0x09, 0x01, 0x01, 0x02, 0x01, 0x5a, 0x80, 0x0b, 0xdd, 0x00],
        ),
        (
            "log",
            PanelMessage::Log {
                level: LogLevel::Warn,
                text: s("display busy"),
            },
            &[
                0x14, 0x02, 0x01, 0x0c, 0x64, 0x69, 0x73, 0x70, 0x6c, 0x61, 0x79, 0x20, 0x62, 0x75,
                0x73, 0x79, 0x49, 0x1f, 0x47, 0x3c, 0x00,
            ],
        ),
        (
            "pong",
            PanelMessage::Pong { nonce: 0x1234 },
            &[0x08, 0x03, 0xb4, 0x24, 0x26, 0xe8, 0xad, 0x41, 0x00],
        ),
    ]
}

fn hex(bytes: &[u8]) -> StdString {
    let items: Vec<StdString> = bytes.iter().map(|b| format!("0x{b:02x}")).collect();
    format!("&[{}]", items.join(", "))
}

fn encoded<T: serde::Serialize>(msg: &T) -> Vec<u8> {
    let mut out = [0u8; MAX_FRAME];
    encode(msg, &mut out).unwrap().to_vec()
}

fn decode_all<T: serde::de::DeserializeOwned>(bytes: &[u8]) -> Vec<Result<T, FrameError>> {
    let mut decoder = FrameDecoder::<T>::new();
    bytes.iter().filter_map(|&b| decoder.push(b)).collect()
}

fn check_golden<T>(cases: Vec<(&'static str, T, &'static [u8])>)
where
    T: serde::Serialize + serde::de::DeserializeOwned + Clone + PartialEq + core::fmt::Debug,
{
    let mut mismatches = Vec::new();
    for (name, msg, golden) in &cases {
        let actual = encoded(msg);
        if actual != *golden {
            mismatches.push(format!("{name}: {}", hex(&actual)));
        }
    }
    assert!(
        mismatches.is_empty(),
        "golden frames differ:\n{}",
        mismatches.join("\n")
    );
    // The frozen bytes decode to the message.
    for (name, msg, golden) in cases {
        assert_eq!(decode_all::<T>(golden), [Ok(msg)], "{name}");
    }
}

#[test]
fn every_host_message_round_trips() {
    for (name, msg, _) in host_golden() {
        assert_eq!(
            decode_all::<HostMessage>(&encoded(&msg)),
            [Ok(msg)],
            "{name}"
        );
    }
}

#[test]
fn every_panel_message_round_trips() {
    for (name, msg, _) in panel_golden() {
        assert_eq!(
            decode_all::<PanelMessage>(&encoded(&msg)),
            [Ok(msg)],
            "{name}"
        );
    }
}

#[test]
fn host_golden_frames_are_frozen() {
    check_golden(host_golden());
}

#[test]
fn panel_golden_frames_are_frozen() {
    check_golden(panel_golden());
}

#[test]
fn the_largest_messages_fit_and_round_trip() {
    let long: String<96> = s(&"é".repeat(48));
    let artist: String<64> = s(&"\0".repeat(64));
    let msg = HostMessage::NowPlaying {
        deck: Deck::B,
        state: DeckState::Loaded {
            transport: Transport::Paused,
            track: Track {
                title: long,
                artist,
                position_ms: u32::MAX,
                duration_ms: u32::MAX,
                bpm: Some(CentiBpm(u32::MAX)),
                key: Some(Key {
                    pitch: PitchClass::B,
                    mode: Mode::Major,
                }),
            },
        },
    };
    let frame = encoded(&msg);
    assert!(frame.len() <= MAX_FRAME);
    assert_eq!(decode_all::<HostMessage>(&frame), [Ok(msg)]);

    let log = PanelMessage::Log {
        level: LogLevel::Debug,
        text: s(&"\u{1}".repeat(96)),
    };
    assert_eq!(decode_all::<PanelMessage>(&encoded(&log)), [Ok(log)]);
}

#[test]
fn protocol_constants_match_the_adr() {
    assert_eq!(PROTOCOL, 1);
    assert_eq!(MAX_MESSAGE, 256);
    assert_eq!(MAX_FRAME, 272);
}
