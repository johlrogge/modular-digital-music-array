//! `mdma recordings`: the recordings the node holds.
//!
//! Read-only for now. The list is the library's own answer (`ListRecordings`, folded by
//! `library_projection::recordings`): the CLI formats it and counts nothing. It goes to the
//! library through the node's gateway, like every other library command.

use crate::ctx::Ctx;
use crate::output::library_error;
use color_eyre::Result;
use hicli::Arg;
use library_ipc_client::{PartInfo, RecordedReading, RecordingInfo, StoredAs};
use mdma_client::LibraryBackend;
use storage_primitives::ByteSize;

/// Print the recordings as JSON, for scripts
#[derive(Debug, Clone, Copy, PartialEq, Eq, Arg)]
#[arg(long = "json")]
pub(crate) struct JsonArg(pub bool);

/// How many characters of a recording's id are shown.
const SHORT_ID_LEN: usize = 8;

fn plural(count: usize, noun: &str) -> String {
    let s = if count == 1 { "" } else { "s" };
    format!("{count} {noun}{s}")
}

/// `2h04m`, `8m19s`, `42s`: the length of a recording, `?` when a part is unknown.
fn length_text(duration_ms: Option<u64>) -> String {
    let Some(ms) = duration_ms else {
        return "?".to_string();
    };
    let seconds = ms / 1000;
    let (hours, minutes, seconds) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    match (hours, minutes) {
        (0, 0) => format!("{seconds}s"),
        (0, _) => format!("{minutes}m{seconds:02}s"),
        _ => format!("{hours}h{minutes:02}m"),
    }
}

/// `1:02:06`: the length of a part, `-` when unknown.
fn clock_text(duration_ms: Option<u64>) -> String {
    let Some(ms) = duration_ms else {
        return "-".to_string();
    };
    let seconds = ms / 1000;
    format!(
        "{}:{:02}:{:02}",
        seconds / 3600,
        seconds / 60 % 60,
        seconds % 60
    )
}

/// When it was made, as the recorder's clock said: the minute, or only the day when the
/// first part was edited. The clock is the recorder's own, which may be wrong or on another
/// zone, so the text says so.
fn recorded_text(recorded: Option<&RecordedReading>) -> String {
    match recorded {
        Some(RecordedReading::At(time)) => {
            format!("{} (recorder clock)", time.naive().format("%Y-%m-%d %H:%M"))
        }
        Some(RecordedReading::Date(date)) => format!("{date} (recorder clock)"),
        None => "date unknown".to_string(),
    }
}

/// The recording line: when, how long, how many parts, from which recorder, which recording.
fn recording_line(recording: &RecordingInfo) -> String {
    let device = recording
        .origin
        .as_ref()
        .map_or("unknown recorder", |origin| origin.device_name.as_str());
    let id = recording.id.to_string();
    let cut_short = if recording.continuation_missing {
        " (cut short)"
    } else {
        ""
    };
    format!(
        "{}  {}  {}  {device}  {}{cut_short}",
        recorded_text(recording.recorded.as_ref()),
        length_text(recording.duration_ms),
        plural(recording.parts.len(), "part"),
        id.get(..SHORT_ID_LEN).unwrap_or(&id),
    )
}

/// A part, indented under its recording: the file it came from, its length, how it is
/// stored and how big that is. A part whose facts are missing says what it can.
fn part_line(part: &PartInfo) -> String {
    let name = part.original_name.clone().unwrap_or_else(|| {
        let hash = part.take.as_str();
        format!("{} (no import record)", hash.get(..19).unwrap_or(hash))
    });
    let stored = match part.stored {
        Some(StoredAs::Flac) => "FLAC",
        Some(StoredAs::Wav) => "WAV",
        None => "?",
    };
    let size = part
        .stored_bytes
        .map_or("?".to_string(), |bytes| ByteSize::new(bytes).to_string());
    format!(
        "  {name}  {}  {stored}  {size}",
        clock_text(part.duration_ms)
    )
}

/// The lines of `list`: each recording, then its parts; a friendly line when there are none.
pub(crate) fn list_lines(recordings: &[RecordingInfo]) -> Vec<String> {
    if recordings.is_empty() {
        return vec!["No recordings yet".to_string()];
    }
    recordings
        .iter()
        .flat_map(|recording| {
            std::iter::once(recording_line(recording)).chain(recording.parts.iter().map(part_line))
        })
        .collect()
}

/// What `list` prints: the lines, or with `--json` the recordings as the library gave them.
fn list_text(recordings: &[RecordingInfo], json: JsonArg) -> Result<String> {
    if json.0 {
        return Ok(serde_json::to_string_pretty(recordings)?);
    }
    Ok(list_lines(recordings).join("\n"))
}

/// The recordings of the node, newest first, each with its parts
fn list_with(library: &LibraryBackend, json: JsonArg) -> Result<String> {
    let recordings = library.list_recordings().map_err(library_error)?;
    list_text(&recordings, json)
}

/// List the recordings the node holds
///
/// Newest first. Each recording shows when it was made on the recorder's own clock, how
/// long it is, how many files make it, the recorder and the start of its id; its files
/// follow, indented. A recording marked (cut short) ends in a file whose continuation the
/// card did not hold.
///
/// # Examples
///
/// ```sh
/// mdma recordings list
/// mdma recordings list --json
/// ```
#[hicli::command]
pub(crate) fn list(json: JsonArg, ctx: &Ctx) -> Result<()> {
    let library = ctx.node().library()?;
    println!("{}", list_with(&library, json)?);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{help, parses, run_arg, usage_error, FakeServices, Setup};
    use library_ipc_client::{
        CanonicalHash, ContentHash, LibraryRequest, LibraryResponse, ProtocolError, TakeFormat,
    };
    use pretty_assertions::assert_eq;

    fn hash(byte: &str) -> CanonicalHash {
        CanonicalHash::try_from(ContentHash::new(format!("sha256:{}", byte.repeat(32)))).unwrap()
    }

    fn part(name: Option<&str>, duration_ms: Option<u64>, stored: Option<StoredAs>) -> PartInfo {
        PartInfo {
            take: hash("ab"),
            original_name: name.map(str::to_string),
            duration_ms,
            stored,
            stored_bytes: stored.map(|_| 1_400_000_000),
            format: stored.map(|_| TakeFormat {
                channels: 2,
                sample_rate: 96_000,
                bits_per_sample: 24,
            }),
        }
    }

    /// A recording as the library answers it, from JSON as it travels (the reading and the
    /// origin are the facts crate's types).
    fn recording(
        recorded: serde_json::Value,
        origin: bool,
        cut_short: bool,
        parts: Vec<PartInfo>,
    ) -> RecordingInfo {
        let duration: Option<u64> = parts.iter().map(|p| p.duration_ms).sum();
        serde_json::from_value(serde_json::json!({
            "id": "1b2c3d4e-5f60-4718-8293-a4b5c6d7e8f9",
            "recorded": recorded,
            "origin": origin.then(|| serde_json::json!({
                "device": "5b1ce000-0000-4000-8000-000020261201",
                "device_name": "DR-40X",
                "profile": "dr-40x",
                "continuation_missing": cut_short,
            })),
            "parts": parts,
            "duration_ms": duration,
            "continuation_missing": cut_short,
        }))
        .unwrap()
    }

    fn three_parts() -> Vec<PartInfo> {
        vec![
            part(
                Some("260314_0099.wav"),
                Some(3_726_000),
                Some(StoredAs::Flac),
            ),
            part(
                Some("260314_0100.wav"),
                Some(3_726_000),
                Some(StoredAs::Flac),
            ),
            part(
                Some("260314_0101.wav"),
                Some(1_000_000),
                Some(StoredAs::Wav),
            ),
        ]
    }

    #[test]
    fn a_recording_is_one_line_with_its_parts_indented_below() {
        let at = serde_json::json!({"At": "2026-03-14T23:11:37"});
        let lines = list_lines(&[recording(at, true, false, three_parts())]);
        assert_eq!(
            lines,
            [
                "2026-03-14 23:11 (recorder clock)  2h20m  3 parts  DR-40X  1b2c3d4e",
                "  260314_0099.wav  1:02:06  FLAC  1.4 GB",
                "  260314_0100.wav  1:02:06  FLAC  1.4 GB",
                "  260314_0101.wav  0:16:40  WAV  1.4 GB",
            ]
        );
    }

    #[test]
    fn a_part_of_unknown_length_is_listed_with_a_dash_and_the_recording_with_a_question_mark() {
        let at = serde_json::json!({"At": "2026-03-14 23:11:37".replace(' ', "T")});
        let parts = vec![
            part(
                Some("260314_0099.wav"),
                Some(3_726_000),
                Some(StoredAs::Flac),
            ),
            part(Some("260314_0100.wav"), None, Some(StoredAs::Wav)),
        ];
        let lines = list_lines(&[recording(at, true, false, parts)]);
        assert_eq!(
            lines,
            [
                "2026-03-14 23:11 (recorder clock)  ?  2 parts  DR-40X  1b2c3d4e",
                "  260314_0099.wav  1:02:06  FLAC  1.4 GB",
                "  260314_0100.wav  -  WAV  1.4 GB",
            ]
        );
    }

    #[test]
    fn a_recording_that_was_cut_short_says_so() {
        let at = serde_json::json!({"At": "2026-03-14T23:11:37"});
        let one = vec![part(
            Some("260329_0118.wav"),
            Some(3_726_000),
            Some(StoredAs::Flac),
        )];
        let lines = list_lines(&[recording(at, true, true, one)]);
        assert_eq!(
            lines[0],
            "2026-03-14 23:11 (recorder clock)  1h02m  1 part  DR-40X  1b2c3d4e (cut short)"
        );
    }

    #[test]
    fn a_recording_with_only_a_date_reads_the_date() {
        let date = serde_json::json!({"Date": "2026-03-14"});
        let lines = list_lines(&[recording(date, true, false, three_parts())]);
        assert_eq!(
            lines[0],
            "2026-03-14 (recorder clock)  2h20m  3 parts  DR-40X  1b2c3d4e"
        );
    }

    #[test]
    fn what_is_not_known_is_said_not_made_up() {
        let unknown = part(None, None, None);
        let lines = list_lines(&[recording(
            serde_json::Value::Null,
            false,
            false,
            vec![unknown],
        )]);
        assert_eq!(
            lines,
            [
                "date unknown  ?  1 part  unknown recorder  1b2c3d4e",
                format!(
                    "  sha256:{} (no import record)  -  ?  ?",
                    &"ab".repeat(32)[..12]
                )
                .as_str(),
            ]
        );
    }

    #[test]
    fn lengths_are_whole_units_and_parts_count_in_the_singular() {
        for (ms, text) in [
            (0, "0s"),
            (42_999, "42s"),
            (499_000, "8m19s"),
            (3_726_000, "1h02m"),
            (8_640_000, "2h24m"),
        ] {
            assert_eq!(length_text(Some(ms)), text);
        }
        assert_eq!(length_text(None), "?");
        assert_eq!(clock_text(Some(3_726_999)), "1:02:06");
        assert_eq!(clock_text(Some(0)), "0:00:00");
        assert_eq!(plural(1, "part"), "1 part");
        assert_eq!(plural(0, "part"), "0 parts");
    }

    #[test]
    fn sizes_are_a_byte_size() {
        let lines = list_lines(&[recording(
            serde_json::Value::Null,
            false,
            false,
            vec![part(Some("a.wav"), Some(1000), Some(StoredAs::Flac))],
        )]);
        assert_eq!(lines[1], "  a.wav  0:00:01  FLAC  1.4 GB");
        assert_eq!(ByteSize::new(1_400_000_000).to_string(), "1.4 GB");
    }

    #[test]
    fn nothing_recorded_yet_gets_a_friendly_line() {
        assert_eq!(list_lines(&[]), ["No recordings yet"]);
    }

    #[test]
    fn json_is_the_recordings_as_the_library_gave_them() {
        let at = serde_json::json!({"At": "2026-03-14T23:11:37"});
        let recordings = vec![recording(at, true, false, three_parts())];
        let text = list_text(&recordings, JsonArg(true)).unwrap();
        let back: Vec<RecordingInfo> = serde_json::from_str(&text).unwrap();
        assert_eq!(back, recordings);
        assert_eq!(list_text(&[], JsonArg(true)).unwrap(), "[]");
    }

    fn library_answering(
        answer: impl Fn(LibraryRequest) -> LibraryResponse + Send + 'static,
    ) -> FakeServices {
        FakeServices::start(Setup {
            library: Some(Box::new(answer)),
            ..Setup::default()
        })
    }

    #[test]
    fn list_asks_the_library_for_the_recordings_and_prints_them() {
        let at = serde_json::json!({"At": "2026-03-14T23:11:37"});
        let recordings = vec![recording(at, true, true, three_parts())];
        let sent = recordings.clone();
        let services = library_answering(move |request| match request {
            LibraryRequest::ListRecordings => LibraryResponse::Recordings {
                recordings: sent.clone(),
            },
            other => panic!("expected ListRecordings, got {other:?}"),
        });
        let text = list_with(&services.library, JsonArg(false)).unwrap();
        assert!(text.starts_with("2026-03-14 23:11 (recorder clock)  2h20m  3 parts"));
        assert!(text.contains("(cut short)"), "{text}");
        assert_eq!(text.lines().count(), 4);
    }

    #[test]
    fn a_node_without_the_recordings_layer_says_so() {
        let services = library_answering(|_| {
            LibraryResponse::Error(ProtocolError::LayerAbsent {
                layer: library_ipc_client::LayerName::Recordings,
            })
        });
        let failed = list_with(&services.library, JsonArg(false));
        assert_eq!(
            crate::test_support::failure_text(failed),
            "layer not installed: recordings"
        );
    }

    #[test]
    fn the_list_command_parses_with_and_without_json() {
        assert_eq!(parses(&["recordings", "list"]), ["recordings", "list"]);
        assert_eq!(
            parses(&["recordings", "list", "--json"]),
            ["recordings", "list"]
        );
        usage_error(&["recordings"]);
        usage_error(&["recordings", "list", "--xml"]);
        assert_eq!(run_arg::<JsonArg>(&[]), Ok(JsonArg(false)));
        assert_eq!(run_arg::<JsonArg>(&["--json"]), Ok(JsonArg(true)));
    }

    #[test]
    fn the_help_says_what_the_clock_is() {
        let text = help(&["recordings", "list", "--help"]);
        assert!(text.contains("recorder's own clock"), "{text}");
        assert!(text.contains("mdma recordings list --json"), "{text}");
        assert!(text.contains("--json"), "{text}");
    }
}
