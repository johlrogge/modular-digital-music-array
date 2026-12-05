//! What the recordings routes' tests share: a recording, and a node that has one.

use crate::test_support::FakeGateway;
use gateway_client::{
    GatewayRequest, GatewayResponse, LibraryRequest, LibraryResponse, SourceEntry, SourceName,
    SourceResponse,
};
use library_ipc_client::{ProtocolError, RecordingId, RecordingInfo};
use recordings_protocol::RecordingsResponse;
use serde_json::json;
use source_protocol::{Capability, SourceDescription, DESCRIBE_PROTO};

/// The id of `recording(n, ..)`.
pub fn recording_id(n: u128) -> RecordingId {
    format!("00000000-0000-4000-8000-{n:012x}").parse().unwrap()
}

/// A recording with the id `recording_id(n)` and a one-part take; `extra` overrides or adds
/// top-level keys.
pub fn recording(n: u128, extra: serde_json::Value) -> RecordingInfo {
    let mut value = json!({
        "id": recording_id(n),
        "recorded": {"Date": "2026-03-14"},
        "origin": {
            "device": "5b1ce000-0000-4000-8000-000020261201",
            "device_name": "DR-40X",
            "profile": "dr-40x",
            "continuation_missing": false,
        },
        "parts": [{
            "take": format!("sha256:{}", "ab".repeat(32)),
            "original_name": "260314_0099.wav",
            "duration_ms": 3_726_000,
            "stored": "flac",
            "stored_bytes": 1_400_000_000u64,
        }],
        "duration_ms": 3_726_000,
        "continuation_missing": false,
    });
    for (key, extra) in extra.as_object().unwrap() {
        value[key] = extra.clone();
    }
    serde_json::from_value(value).unwrap()
}

/// The name of the node's recordings source in `node`.
pub fn usb() -> SourceName {
    SourceName::new("usb").unwrap()
}

/// What the recordings source says it is.
pub fn description() -> SourceDescription {
    SourceDescription {
        name: usb(),
        version: "1".to_string(),
        proto: DESCRIBE_PROTO,
        capabilities: [Capability::Recordings].into(),
        writes: Default::default(),
        config: None,
    }
}

/// A node with a recordings source that answers every request with `source`, and a library whose
/// `GetRecording` is answered with `library`.
pub fn node(
    source: RecordingsResponse,
    library: Result<RecordingInfo, ProtocolError>,
) -> FakeGateway {
    FakeGateway::start(move |request| match request {
        GatewayRequest::DescribeSources => {
            GatewayResponse::source_entries(vec![SourceEntry::Described(description())])
        }
        GatewayRequest::Source { name, .. } => {
            GatewayResponse::source(name.clone(), &SourceResponse::Recordings(source.clone()))
        }
        GatewayRequest::Library {
            request: LibraryRequest::GetRecording { .. },
        } => GatewayResponse::Library {
            response: match &library {
                Ok(recording) => LibraryResponse::Recording {
                    recording: recording.clone(),
                },
                Err(e) => LibraryResponse::Error(e.clone()),
            },
        },
        other => panic!("unexpected {other:?}"),
    })
}
