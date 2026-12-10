//! The console part of the package (`console/`, ADR-049 section 9): it is a valid extension, and the
//! JSON its tests feed the JavaScript is what the protocol types write, so that a field renamed on
//! either side fails here and in `just console-js-test`.

use serde::{de::DeserializeOwned, Serialize};
use source_protocol::SourceResponse;
use std::path::{Path, PathBuf};
use usb_protocol::{DeviceEntry, UsbImportStatus};

fn console_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("console")
}

#[test]
fn the_console_part_of_the_package_is_a_valid_extension() {
    console_extension::validate_source_dir(&console_dir(), "mdma-usb").unwrap();
}

/// The fixture `name`, read as a `T` and written again: the same JSON, field for field.
fn round_trips<T: DeserializeOwned + Serialize>(name: &str) {
    let path = console_dir().join("tests/fixtures").join(name);
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path:?}: {e}"));
    let fixture: serde_json::Value = serde_json::from_str(&text).unwrap();
    let parsed: T = serde_json::from_value(fixture.clone())
        .unwrap_or_else(|e| panic!("{name} is not what the protocol reads: {e}"));
    assert_eq!(
        serde_json::to_value(parsed).unwrap(),
        fixture,
        "{name} is not what the protocol writes"
    );
}

#[test]
fn the_json_the_javascript_tests_use_is_what_the_protocol_writes() {
    round_trips::<DeviceEntry>("device_entry.json");
    round_trips::<DeviceEntry>("device_entry_ejected.json");
    round_trips::<DeviceEntry>("device_entry_no_medium.json");
    round_trips::<DeviceEntry>("device_entry_rekordbox_stick.json");
    round_trips::<UsbImportStatus>("import_status.json");
    round_trips::<UsbImportStatus>("import_status_planned.json");
    // and the envelopes the console forwards them in
    round_trips::<SourceResponse>("devices_answer.json");
    round_trips::<SourceResponse>("status_answer.json");
}
