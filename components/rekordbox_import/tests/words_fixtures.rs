//! The words the console shows for a page of a rekordbox plan are the node's: the JSON under
//! `usb_protocol/tests/fixtures/words_*.json` is built here from [`rekordbox_import::words`], and
//! the console's JS tests check its own copy against the same files. A wording changed here fails
//! this test until the fixture (and so the console) follows.

use pretty_assertions::assert_eq;
use rekordbox_import::{words, Origin};
use rekordbox_import_report::{ChangeAction, MissingReason};
use serde_json::{json, Value};
use std::path::Path;

fn fixture(name: &str) -> Value {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../usb_protocol/tests/fixtures")
        .join(name);
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path:?}: {e}"));
    serde_json::from_str(&text).unwrap()
}

#[test]
fn the_missing_reasons_the_console_words_are_the_nodes() {
    let stick = Origin::Stick {
        label: "STICK".into(),
    };
    let absent = stick.absent_reason();
    // every reason this version writes (it never writes `Unknown`), and a refusal with its kind
    let reasons = [
        MissingReason::NotInLibrary,
        MissingReason::Ambiguous,
        MissingReason::Absent,
        MissingReason::Deleted,
        MissingReason::Purged,
        MissingReason::Empty,
        MissingReason::Unreadable,
        MissingReason::Refused("undecodable".into()),
        MissingReason::ConversionFailed,
        MissingReason::HashMismatch,
        MissingReason::Excluded,
    ];
    let built = json!({
        "absent": absent,
        "reasons": reasons
            .iter()
            .map(|r| json!({ "reason": r, "words": words::missing_reason(r, absent) }))
            .collect::<Vec<_>>(),
        "unknown": words::missing_reason(&MissingReason::Unknown, absent),
    });
    assert_eq!(built, fixture("words_missing_reason.json"));
}

#[test]
fn the_change_actions_the_console_words_are_the_nodes() {
    let actions = [
        ChangeAction::Write,
        ChangeAction::Retract,
        ChangeAction::RetractIfImported,
        ChangeAction::KeptMdma,
        ChangeAction::Conflict,
    ];
    let built: Vec<Value> = actions
        .into_iter()
        .map(|a| json!({ "action": a, "words": words::change_action(a) }))
        .collect();
    assert_eq!(Value::Array(built), fixture("words_change_action.json"));
}
