//! Stream source protocol — spoken between the queue manager and all playback sources.
//!
//! **Framing:** All messages are JSON objects. Commands are tagged with `"cmd"` and
//! responses with `"status"`, using internally-tagged serde representation. Every
//! message is self-describing, which works well with NNG's message-based framing.
//!
//! **Polling:** The queue manager polls `StreamCommand::Loaded` every 200ms to detect
//! track completion. Upon receiving `StreamPlaybackState::Finished`, the queue manager
//! advances to the next entry.
//!
//! **Gapless:** The queue manager may send `Preload { content_hash }` with the next
//! track. The source switches to it without a gap when the current track ends; there
//! are no push events. The switch is observed through the `Loaded` poll as
//! `content_hash` changing to the preloaded hash (`Loaded` always describes the track
//! currently audible). `ClearPreload` cancels a pending preload.
//!
//! **Recordings:** `LoadRecording` loads a recording as one item (ADR-065 §2): the source
//! joins its parts gaplessly, reports position and duration over the whole of it and
//! `Finished` only after its last part. While one is loaded `Loaded` names it in
//! `recording` (`content_hash` is `None`), and the source keeps its own preload slot.

use music_primitives::{ContentHash, RecordingId};
pub use playback_primitives::{AudioOutputConfig, AudioSinkInfo, Click, OutputHealth, PositionMs};

/// Commands sent FROM the queue manager TO a stream source.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum StreamCommand {
    /// Load content by content hash. Used by file-backed sources (mdma-audio).
    /// Streaming sources (bluetooth, radio) do not use Load — they play whatever
    /// their source currently has active.
    ///
    /// `click` makes the source tick along a beat grid while this track plays (the
    /// editor's metronome); absent, it does not, so a plain load always clears an
    /// earlier click. An older source ignores it and plays without.
    Load {
        content_hash: ContentHash,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        click: Option<Click>,
    },
    /// Load the recording `recording` as one continuous item, paused at its start
    /// (ADR-065 §2). A source that cannot play it (not stored, gone, a part of
    /// unknown length) answers `Error` with why. File playback sources only; an
    /// older source answers "invalid command".
    LoadRecording { recording: RecordingId },
    /// Preload the track that follows the current one so the source can switch
    /// to it gaplessly. Replaces any existing preload. File playback sources only.
    Preload { content_hash: ContentHash },
    /// Discard any preloaded track. File playback sources only.
    ClearPreload,
    /// Start or resume playback.
    Play,
    /// Pause playback without unloading.
    Pause,
    /// Stop and unload current content.
    Stop,
    /// Move the audible track to `position_ms`. The play state stays as it
    /// was. The source drops any preload (re-issue `Preload` afterwards).
    /// File playback sources only; an older source answers "invalid command".
    Seek { position_ms: PositionMs },
    /// Query what is currently loaded and its playback state.
    Loaded,
    /// List available audio output devices. File playback sources only.
    ListOutputs,
    /// Set the active audio output device. File playback sources only.
    SetOutput { device_name: String },
    /// Get the currently active audio output configuration. File playback sources only.
    GetOutput,
    /// Mute or unmute the source's output (ADR-064): it keeps playing and its
    /// clock keeps running, it renders silence. Node-wide, persisted by the
    /// source. Answers `Ok`. File playback sources only; an older source
    /// answers "invalid command".
    SetMute { muted: bool },
    /// Connectivity check.
    Ping,
}

/// Responses from a stream source.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum StreamResponse {
    /// Command accepted.
    Ok,
    /// Response to Loaded query.
    ///
    /// `output` reports whether the source's audio output is pulling samples,
    /// independent of `info.state` (ADR-028). `None` from an older source (or one with
    /// no notion of output).
    ///
    /// `muted` reports whether the output renders silence (ADR-064), independent of
    /// both. `None` from an older source.
    Loaded {
        info: Option<StreamTrackInfo>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        output: Option<OutputHealth>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        muted: Option<bool>,
    },
    /// Response to ListOutputs.
    Outputs { sinks: Vec<AudioSinkInfo> },
    /// Response to GetOutput / SetOutput.
    Output { config: AudioOutputConfig },
    /// Pong.
    Pong,
    /// Command failed.
    Error { message: String },
}

/// What a stream source currently has loaded.
/// None = source is idle/stopped. Some = source has content active.
///
/// `content_hash`, `position_ms` and `duration_ms` describe the track currently
/// being HEARD (audible). A gapless switch is observed as `content_hash`
/// changing to the hash previously given via `Preload`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct StreamTrackInfo {
    /// Playback state of the loaded content.
    pub state: StreamPlaybackState,
    /// Content hash of the audible track (file-backed sources; None for streaming sources).
    pub content_hash: Option<ContentHash>,
    /// Human-readable track title.
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album: Option<String>,
    /// Playback position in milliseconds.
    pub position_ms: Option<u64>,
    /// Total duration in milliseconds.
    pub duration_ms: Option<u64>,
    /// The track the source will play next, if any: the pending track once
    /// the source committed (promoted) to it, otherwise the registered or
    /// parked preload. Once committed (promoted) it can no longer be
    /// replaced: a new `Preload` then queues a track after it. It stays
    /// reported until it becomes audible (`content_hash` switches to it).
    /// Absent in JSON from older sources; defaults to None.
    #[serde(default)]
    pub preloaded: Option<ContentHash>,
    /// The recording that is audible, when one is (then `content_hash` is `None`).
    /// Absent in JSON from older sources and for a track.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recording: Option<RecordingId>,
}

/// The playback state of what is currently loaded.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StreamPlaybackState {
    Playing,
    Paused,
    /// Track or content has naturally ended.
    /// The queue manager polls `Loaded` and advances when it sees this state.
    Finished,
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    // StreamCommand serialization tests

    #[test]
    fn stream_command_play_serialize() {
        let cmd = StreamCommand::Play;
        let json = serde_json::to_string(&cmd).unwrap();
        assert_eq!(json, r#"{"cmd":"play"}"#);
    }

    #[test]
    fn stream_command_play_deserialize() {
        let parsed: StreamCommand = serde_json::from_str(r#"{"cmd":"play"}"#).unwrap();
        assert!(matches!(parsed, StreamCommand::Play));
    }

    #[test]
    fn stream_command_pause_serialize() {
        let cmd = StreamCommand::Pause;
        let json = serde_json::to_string(&cmd).unwrap();
        assert_eq!(json, r#"{"cmd":"pause"}"#);
    }

    #[test]
    fn stream_command_pause_deserialize() {
        let parsed: StreamCommand = serde_json::from_str(r#"{"cmd":"pause"}"#).unwrap();
        assert!(matches!(parsed, StreamCommand::Pause));
    }

    #[test]
    fn stream_command_stop_serialize() {
        let cmd = StreamCommand::Stop;
        let json = serde_json::to_string(&cmd).unwrap();
        assert_eq!(json, r#"{"cmd":"stop"}"#);
    }

    #[test]
    fn stream_command_stop_deserialize() {
        let parsed: StreamCommand = serde_json::from_str(r#"{"cmd":"stop"}"#).unwrap();
        assert!(matches!(parsed, StreamCommand::Stop));
    }

    #[test]
    fn stream_command_list_outputs_serialize() {
        let cmd = StreamCommand::ListOutputs;
        let json = serde_json::to_string(&cmd).unwrap();
        assert_eq!(json, r#"{"cmd":"list_outputs"}"#);
    }

    #[test]
    fn stream_command_list_outputs_deserialize() {
        let parsed: StreamCommand = serde_json::from_str(r#"{"cmd":"list_outputs"}"#).unwrap();
        assert!(matches!(parsed, StreamCommand::ListOutputs));
    }

    #[test]
    fn stream_command_set_output_serialize() {
        let cmd = StreamCommand::SetOutput {
            device_name: "alsa_output.usb-1".to_string(),
        };
        let json = serde_json::to_string(&cmd).unwrap();
        assert_eq!(
            json,
            r#"{"cmd":"set_output","device_name":"alsa_output.usb-1"}"#
        );
    }

    #[test]
    fn stream_command_set_mute_round_trips() {
        let cmd = StreamCommand::SetMute { muted: true };
        let json = serde_json::to_string(&cmd).unwrap();
        assert_eq!(json, r#"{"cmd":"set_mute","muted":true}"#);
        assert_eq!(serde_json::from_str::<StreamCommand>(&json).unwrap(), cmd);
    }

    #[test]
    fn a_loaded_answer_carries_the_mute_and_an_older_one_has_none() {
        let json = serde_json::to_string(&StreamResponse::Loaded {
            info: None,
            output: None,
            muted: Some(true),
        })
        .unwrap();
        assert_eq!(json, r#"{"status":"loaded","info":null,"muted":true}"#);
        let old: StreamResponse =
            serde_json::from_str(r#"{"status":"loaded","info":null}"#).unwrap();
        assert!(matches!(old, StreamResponse::Loaded { muted: None, .. }));
    }

    #[test]
    fn stream_command_set_output_deserialize() {
        let parsed: StreamCommand =
            serde_json::from_str(r#"{"cmd":"set_output","device_name":"alsa_output.usb-1"}"#)
                .unwrap();
        assert!(matches!(parsed, StreamCommand::SetOutput { .. }));
        if let StreamCommand::SetOutput { device_name } = parsed {
            assert_eq!(device_name, "alsa_output.usb-1");
        }
    }

    #[test]
    fn stream_command_get_output_serialize() {
        let cmd = StreamCommand::GetOutput;
        let json = serde_json::to_string(&cmd).unwrap();
        assert_eq!(json, r#"{"cmd":"get_output"}"#);
    }

    #[test]
    fn stream_command_get_output_deserialize() {
        let parsed: StreamCommand = serde_json::from_str(r#"{"cmd":"get_output"}"#).unwrap();
        assert!(matches!(parsed, StreamCommand::GetOutput));
    }

    #[test]
    fn stream_command_load_serialize() {
        let cmd = StreamCommand::Load {
            content_hash: ContentHash::new("abc123"),
            click: None,
        };
        let json = serde_json::to_string(&cmd).unwrap();
        assert_eq!(json, r#"{"cmd":"load","content_hash":"abc123"}"#);
    }

    #[test]
    fn stream_command_load_deserialize() {
        let parsed: StreamCommand =
            serde_json::from_str(r#"{"cmd":"load","content_hash":"abc123"}"#).unwrap();
        assert!(matches!(parsed, StreamCommand::Load { .. }));
        if let StreamCommand::Load {
            content_hash,
            click,
        } = parsed
        {
            assert_eq!(content_hash, ContentHash::new("abc123"));
            assert_eq!(click, None, "an older playback sends no click");
        }
    }

    #[test]
    fn stream_command_load_with_a_click_round_trips() {
        let cmd = StreamCommand::Load {
            content_hash: ContentHash::new("abc123"),
            click: Some(Click::try_new(250, 12_800, 4).unwrap()),
        };
        let json = serde_json::to_string(&cmd).unwrap();
        assert_eq!(
            json,
            r#"{"cmd":"load","content_hash":"abc123","click":{"first_beat_ms":250,"bpm_hundredths":12800,"beats_per_bar":4}}"#
        );
        assert_eq!(serde_json::from_str::<StreamCommand>(&json).unwrap(), cmd);
    }

    #[test]
    fn stream_command_preload_round_trip() {
        let cmd = StreamCommand::Preload {
            content_hash: ContentHash::new("next1"),
        };
        let json = serde_json::to_string(&cmd).unwrap();
        assert_eq!(json, r#"{"cmd":"preload","content_hash":"next1"}"#);
        let parsed: StreamCommand = serde_json::from_str(&json).unwrap();
        assert!(matches!(
            parsed,
            StreamCommand::Preload { content_hash } if content_hash == ContentHash::new("next1")
        ));
    }

    #[test]
    fn stream_command_seek_round_trip() {
        let seek = StreamCommand::Seek {
            position_ms: PositionMs::new(90_000),
        };
        let json = serde_json::to_string(&seek).unwrap();
        assert_eq!(json, r#"{"cmd":"seek","position_ms":90000}"#);
        let parsed: StreamCommand = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed, seek);
    }

    #[test]
    fn stream_command_clear_preload_round_trip() {
        let json = serde_json::to_string(&StreamCommand::ClearPreload).unwrap();
        assert_eq!(json, r#"{"cmd":"clear_preload"}"#);
        let parsed: StreamCommand = serde_json::from_str(&json).unwrap();
        assert!(matches!(parsed, StreamCommand::ClearPreload));
    }

    fn sample_info(preloaded: Option<ContentHash>) -> StreamTrackInfo {
        StreamTrackInfo {
            state: StreamPlaybackState::Playing,
            content_hash: Some(ContentHash::new("abc123")),
            title: None,
            artist: None,
            album: None,
            position_ms: Some(1),
            duration_ms: Some(2),
            preloaded,
            recording: None,
        }
    }

    const RECORDING: &str = "1b2c3d4e-5f60-4718-8293-a4b5c6d7e8f9";

    #[test]
    fn load_recording_round_trips() {
        let cmd = StreamCommand::LoadRecording {
            recording: RECORDING.parse().unwrap(),
        };
        let json = serde_json::to_string(&cmd).unwrap();
        assert_eq!(
            json,
            format!(r#"{{"cmd":"load_recording","recording":"{RECORDING}"}}"#)
        );
        assert_eq!(serde_json::from_str::<StreamCommand>(&json).unwrap(), cmd);
    }

    /// Golden: what a source says of a track is byte for byte what it said
    /// before recordings could play.
    #[test]
    fn a_track_info_has_no_recording_on_the_wire() {
        let json = serde_json::to_string(&sample_info(None)).unwrap();
        assert_eq!(
            json,
            r#"{"state":"playing","content_hash":"abc123","title":null,"artist":null,"album":null,"position_ms":1,"duration_ms":2,"preloaded":null}"#
        );
    }

    #[test]
    fn a_recording_info_names_the_recording_and_no_hash() {
        let info = StreamTrackInfo {
            content_hash: None,
            recording: Some(RECORDING.parse().unwrap()),
            ..sample_info(None)
        };
        let json = serde_json::to_string(&info).unwrap();
        assert!(
            json.contains(&format!(r#""recording":"{RECORDING}""#)),
            "{json}"
        );
        assert!(json.contains(r#""content_hash":null"#), "{json}");
        assert_eq!(
            serde_json::from_str::<StreamTrackInfo>(&json).unwrap(),
            info
        );
    }

    #[test]
    fn stream_track_info_round_trip_with_preloaded() {
        let info = sample_info(Some(ContentHash::new("next1")));
        let json = serde_json::to_string(&info).unwrap();
        assert!(json.contains(r#""preloaded":"next1""#));
        let parsed: StreamTrackInfo = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed, info);
    }

    #[test]
    fn stream_track_info_round_trip_without_preloaded() {
        let info = sample_info(None);
        let json = serde_json::to_string(&info).unwrap();
        let parsed: StreamTrackInfo = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed, info);
    }

    #[test]
    fn stream_track_info_old_json_without_preloaded_parses() {
        let json = r#"{"state":"playing","content_hash":"abc123","title":null,"artist":null,"album":null,"position_ms":1,"duration_ms":2}"#;
        let parsed: StreamTrackInfo = serde_json::from_str(json).unwrap();
        assert_eq!(parsed.preloaded, None);
        assert_eq!(parsed, sample_info(None));
    }

    // StreamResponse serialization tests

    #[test]
    fn stream_response_loaded_none_serialize() {
        let resp = StreamResponse::Loaded {
            info: None,
            output: None,
            muted: None,
        };
        let json = serde_json::to_string(&resp).unwrap();
        assert_eq!(json, r#"{"status":"loaded","info":null}"#);
    }

    #[test]
    fn stream_response_loaded_none_deserialize() {
        let parsed: StreamResponse =
            serde_json::from_str(r#"{"status":"loaded","info":null}"#).unwrap();
        assert!(matches!(
            parsed,
            StreamResponse::Loaded {
                info: None,
                output: None,
                muted: None
            }
        ));
    }

    #[test]
    fn loaded_without_output_field_deserializes_to_none() {
        let parsed: StreamResponse =
            serde_json::from_str(r#"{"status":"loaded","info":null}"#).unwrap();
        let StreamResponse::Loaded { output, .. } = parsed else {
            panic!("expected Loaded");
        };
        assert_eq!(output, None);
    }

    #[test]
    fn loaded_output_roundtrips_for_every_health() {
        for health in [
            OutputHealth::Absent,
            OutputHealth::Starting,
            OutputHealth::Running,
            OutputHealth::Stalled,
        ] {
            let json = serde_json::to_string(&StreamResponse::Loaded {
                info: None,
                output: Some(health),
                muted: None,
            })
            .unwrap();
            let StreamResponse::Loaded { output, .. } = serde_json::from_str(&json).unwrap() else {
                panic!("expected Loaded");
            };
            assert_eq!(output, Some(health), "json: {json}");
        }
    }

    #[test]
    fn stream_response_pong_serialize() {
        let resp = StreamResponse::Pong;
        let json = serde_json::to_string(&resp).unwrap();
        assert_eq!(json, r#"{"status":"pong"}"#);
    }

    #[test]
    fn stream_response_pong_deserialize() {
        let parsed: StreamResponse = serde_json::from_str(r#"{"status":"pong"}"#).unwrap();
        assert!(matches!(parsed, StreamResponse::Pong));
    }

    #[test]
    fn stream_response_error_serialize() {
        let resp = StreamResponse::Error {
            message: "something broke".to_string(),
        };
        let json = serde_json::to_string(&resp).unwrap();
        assert_eq!(json, r#"{"status":"error","message":"something broke"}"#);
    }

    #[test]
    fn stream_response_error_deserialize() {
        let parsed: StreamResponse =
            serde_json::from_str(r#"{"status":"error","message":"something broke"}"#).unwrap();
        assert!(matches!(parsed, StreamResponse::Error { .. }));
        if let StreamResponse::Error { message } = parsed {
            assert_eq!(message, "something broke");
        }
    }

    #[test]
    fn stream_response_outputs_serialize() {
        let resp = StreamResponse::Outputs {
            sinks: vec![AudioSinkInfo {
                name: "alsa_output.usb-1".to_string(),
                description: Some("USB Audio".to_string()),
                max_sample_rate: Some(192_000),
            }],
        };
        let json = serde_json::to_string(&resp).unwrap();
        assert_eq!(
            json,
            r#"{"status":"outputs","sinks":[{"name":"alsa_output.usb-1","description":"USB Audio","max_sample_rate":192000}]}"#
        );
    }

    #[test]
    fn stream_response_outputs_deserialize() {
        let parsed: StreamResponse = serde_json::from_str(
            r#"{"status":"outputs","sinks":[{"name":"alsa_output.usb-1","description":"USB Audio","max_sample_rate":192000}]}"#,
        )
        .unwrap();
        assert!(matches!(parsed, StreamResponse::Outputs { .. }));
        if let StreamResponse::Outputs { sinks } = parsed {
            assert_eq!(sinks.len(), 1);
            assert_eq!(sinks[0].name, "alsa_output.usb-1");
            assert_eq!(sinks[0].description.as_deref(), Some("USB Audio"));
            assert_eq!(sinks[0].max_sample_rate, Some(192_000));
        }
    }

    #[test]
    fn stream_response_output_serialize() {
        let resp = StreamResponse::Output {
            config: AudioOutputConfig {
                device_name: Some("alsa_output.usb-1".to_string()),
                sample_rate: Some(44100),
                channels: Some(2),
                conversion: None,
            },
        };
        let json = serde_json::to_string(&resp).unwrap();
        assert_eq!(
            json,
            r#"{"status":"output","config":{"device_name":"alsa_output.usb-1","sample_rate":44100,"channels":2}}"#
        );
    }

    #[test]
    fn stream_response_output_deserialize() {
        let parsed: StreamResponse = serde_json::from_str(
            r#"{"status":"output","config":{"device_name":"alsa_output.usb-1","sample_rate":44100,"channels":2}}"#,
        )
        .unwrap();
        assert!(matches!(parsed, StreamResponse::Output { .. }));
        if let StreamResponse::Output { config } = parsed {
            assert_eq!(config.device_name.as_deref(), Some("alsa_output.usb-1"));
            assert_eq!(config.sample_rate, Some(44100));
            assert_eq!(config.channels, Some(2));
        }
    }

    #[test]
    fn stream_response_loaded_some_finished_uses_partial_eq() {
        let track = StreamTrackInfo {
            state: StreamPlaybackState::Finished,
            content_hash: Some(ContentHash::new("abc123")),
            title: Some("Test Track".to_string()),
            artist: Some("Test Artist".to_string()),
            album: Some("Test Album".to_string()),
            position_ms: Some(30_000),
            duration_ms: Some(180_000),
            preloaded: None,
            recording: None,
        };
        let expected = StreamTrackInfo {
            state: StreamPlaybackState::Finished,
            content_hash: Some(ContentHash::new("abc123")),
            title: Some("Test Track".to_string()),
            artist: Some("Test Artist".to_string()),
            album: Some("Test Album".to_string()),
            position_ms: Some(30_000),
            duration_ms: Some(180_000),
            preloaded: None,
            recording: None,
        };
        assert_eq!(track, expected);
    }
}
