//! The console part of the package (`console/`, ADR-049 section 9): it is a valid extension, and the
//! JSON its tests feed the JavaScript is what the protocol types write, so that a field renamed on
//! either side fails here and in `just console-js-test`.

use serde::{de::DeserializeOwned, Serialize};
use serde_json::{json, Value};
use source_protocol::{CaptureError, SourceRequest, SourceResponse};
use std::path::{Path, PathBuf};

fn console_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("console")
}

fn fixture(name: &str) -> Value {
    let path = console_dir().join("tests/fixtures").join(name);
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path:?}: {e}"));
    serde_json::from_str(&text).unwrap_or_else(|e| panic!("{path:?}: {e}"))
}

#[test]
fn the_console_part_of_the_package_is_a_valid_extension() {
    console_extension::validate_source_dir(&console_dir(), "mdma-capture").unwrap();
}

#[test]
fn the_panel_needs_the_capture_capability_and_sits_on_the_recordings_page() {
    let path = console_dir().join("extension.json");
    let manifest: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    assert_eq!(manifest["requires"], json!(["capture"]));
    assert_eq!(
        manifest["contributes"],
        json!([{ "slot": "panel", "mount": "recordings.top", "id": "record" }])
    );
}

/// `value` read as a `T` and written again: the same JSON, field for field.
fn round_trips<T: DeserializeOwned + Serialize>(name: &str, value: Value) {
    let parsed: T = serde_json::from_value(value.clone())
        .unwrap_or_else(|e| panic!("{name} is not what the protocol reads: {e}"));
    assert_eq!(
        serde_json::to_value(parsed).unwrap(),
        value,
        "{name} is not what the protocol writes"
    );
}

#[test]
fn the_answers_the_javascript_tests_use_are_what_the_protocol_writes() {
    for name in [
        "inputs_answer.json",
        "status_recording_answer.json",
        "status_idle_answer.json",
        "status_idle_last_answer.json",
        "stopped_answer.json",
    ] {
        round_trips::<SourceResponse>(name, fixture(name));
    }
}

#[test]
fn the_words_in_the_answers_are_the_ones_the_source_says() {
    use source_protocol::CaptureResponse;
    for name in [
        "status_recording_answer.json",
        "status_idle_answer.json",
        "status_idle_last_answer.json",
        "stopped_answer.json",
    ] {
        let SourceResponse::Capture(answer) = serde_json::from_value(fixture(name)).unwrap() else {
            panic!("{name} is not a capture answer");
        };
        match answer {
            CaptureResponse::Status { status, lines } => {
                assert_eq!(lines, capture_view::capture_lines(&status), "{name}")
            }
            CaptureResponse::Stopped { summary, lines } => {
                assert_eq!(lines, capture_view::session_lines(&summary), "{name}")
            }
            other => panic!("{name}: {other:?}"),
        }
    }
}

/// How many errors the protocol has, and which of them this is: an exhaustive `match`, so a new
/// variant does not compile until it is named here, and the test below fails until the fixture has it.
fn position_and_tag(error: &CaptureError) -> (usize, &'static str) {
    match error {
        CaptureError::AlreadyRecording => (0, "already_recording"),
        CaptureError::NotRecording => (1, "not_recording"),
        CaptureError::NoInput => (2, "no_input"),
        CaptureError::SeveralInputs { .. } => (3, "several_inputs"),
        CaptureError::NoSuchInput { .. } => (4, "no_such_input"),
        CaptureError::UnsupportedFormat { .. } => (5, "unsupported_format"),
        CaptureError::NotEnoughSpace { .. } => (6, "not_enough_space"),
        CaptureError::SinkAtOtherRate { .. } => (7, "sink_at_other_rate"),
        CaptureError::Failed { .. } => (8, "failed"),
    }
}

/// The number of variants `position_and_tag` names.
const ERRORS: usize = 9;

#[test]
fn the_errors_the_javascript_words_are_what_the_protocol_writes_one_for_each_variant() {
    let errors = fixture("errors.json");
    let errors = errors.as_object().unwrap();
    let mut seen = std::collections::BTreeSet::new();
    for (name, error) in errors {
        round_trips::<CaptureError>(name, error.clone());
        let parsed: CaptureError = serde_json::from_value(error.clone()).unwrap();
        let (position, tag) = position_and_tag(&parsed);
        // the `kind` tag is the key, and the console puts the error in a refusal's `detail` as it is
        assert_eq!(tag, name);
        assert_eq!(error["kind"], json!(name));
        seen.insert(position);
    }
    assert_eq!(
        seen,
        (0..ERRORS).collect(),
        "errors.json has one entry for each variant of CaptureError"
    );
}

#[test]
fn the_requests_the_javascript_sends_are_the_protocols() {
    use capture_protocol::{CaptureRequest, InputName, SampleBits};
    use std::num::NonZeroU32;
    let wanted = [
        (
            "start_default",
            CaptureRequest::Start {
                device: None,
                rate: None,
                bits: None,
            },
        ),
        (
            "start_chosen",
            CaptureRequest::Start {
                device: Some(InputName::new("alsa_input.tascam").unwrap()),
                rate: NonZeroU32::new(96_000),
                bits: Some(SampleBits::B24),
            },
        ),
        ("stop", CaptureRequest::Stop),
        ("status", CaptureRequest::Status),
        ("inputs", CaptureRequest::Inputs),
    ];
    let requests = fixture("requests.json");
    assert_eq!(requests.as_object().unwrap().len(), wanted.len());
    for (name, request) in wanted {
        let sent: SourceRequest = serde_json::from_value(requests[name].clone())
            .unwrap_or_else(|e| panic!("{name} is not what the protocol reads: {e}"));
        assert_eq!(
            serde_json::to_value(sent).unwrap(),
            serde_json::to_value(SourceRequest::Capture(request)).unwrap(),
            "{name}"
        );
    }
}
