//! A recording as one row: the library's answer (`RecordingInfo`) said in words, once, for the
//! CLI's list and the console's.

use crate::duration::{duration_text, Precision};
use crate::text::plural;
use library_ipc_protocol::{PartInfo, RecordedReading, RecordingInfo, RecordingState, StoredAs};
use music_primitives::CoverHash;
use serde::Serialize;
use storage_primitives::ByteSize;

/// How many characters of a recording's id are shown.
pub const SHORT_ID_LEN: usize = 8;

/// The start of an id, as shown: the first [`SHORT_ID_LEN`] characters.
pub fn short_id(id: &str) -> &str {
    id.get(..SHORT_ID_LEN).unwrap_or(id)
}

/// What the user calls a recording: its title, else the date it is published under, else the
/// start of its id. The one rule for the CLI and the TUI.
pub fn recording_name(recording: &RecordingInfo) -> String {
    if let Some(title) = &recording.metadata.title {
        return title.to_string();
    }
    if let Some(date) = recording.date() {
        return date.to_string();
    }
    let id = recording.id.to_string();
    short_id(&id).to_string()
}

/// `2h04m`, `8m19s`, `42s`: the length of a recording, `?` when a part is unknown.
pub fn length_text(duration_ms: Option<u64>) -> String {
    let Some(ms) = duration_ms else {
        return "?".to_string();
    };
    duration_text(ms / 1000, Precision::Minutes)
}

/// `1:02:06`: the length of a part, `-` when unknown.
pub fn clock_text(duration_ms: Option<u64>) -> String {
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
pub fn recorded_text(recorded: Option<&RecordedReading>) -> String {
    match recorded {
        Some(RecordedReading::At(time)) => {
            format!("{} (recorder clock)", time.naive().format("%Y-%m-%d %H:%M"))
        }
        Some(RecordedReading::Date(date)) => format!("{date} (recorder clock)"),
        None => "date unknown".to_string(),
    }
}

/// A part of a recording: the file it came from, its length, how it is stored and how big that
/// is. A part whose facts are missing says what it can.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PartRow {
    /// The file name on the recorder, or the start of the take's hash when no import says it.
    pub name: String,
    /// `1:02:06`, `-` when unknown.
    pub duration: String,
    /// `FLAC`, `WAV`, `?` when unknown.
    pub format: String,
    /// `1.4 GB`, `?` when unknown.
    pub size: String,
}

impl PartRow {
    pub fn new(part: &PartInfo) -> Self {
        let name = part.original_name.clone().unwrap_or_else(|| {
            let hash = part.take.as_str();
            format!("{} (no import record)", hash.get(..19).unwrap_or(hash))
        });
        let format = match part.stored {
            Some(StoredAs::Flac) => "FLAC",
            Some(StoredAs::Wav) => "WAV",
            None => "?",
        };
        let size = part
            .stored_bytes
            .map_or("?".to_string(), |bytes| ByteSize::new(bytes).to_string());
        Self {
            name,
            duration: clock_text(part.duration_ms),
            format: format.to_string(),
            size,
        }
    }

    /// The part, indented under its recording.
    pub fn line(&self) -> String {
        format!(
            "  {}  {}  {}  {}",
            self.name, self.duration, self.format, self.size
        )
    }
}

/// One recording, said in words: what the list of the CLI and the console's shows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RecordingRow {
    /// The whole id.
    pub id: String,
    /// The start of the id, which the CLI takes to name a recording.
    pub short_id: String,
    pub title: Option<String>,
    pub artist: Option<String>,
    pub genre: Option<String>,
    pub description: Option<String>,
    /// When it was made, on the recorder's own clock (see [`recorded_text`]).
    pub recorded: String,
    /// `2h04m`, `?` when a part's length is unknown.
    pub length: String,
    pub parts: Vec<PartRow>,
    /// The recorder it came from, `unknown recorder` when no import says.
    pub device: String,
    /// The chain ends in a part whose continuation the card did not hold.
    pub cut_short: bool,
    pub state: RecordingState,
    /// The image the metadata states as the cover. Not serialized: where a browser gets it is
    /// the console's to say (a route this component knows nothing of), which wraps the row.
    #[serde(skip)]
    pub cover: Option<CoverHash>,
}

impl RecordingRow {
    pub fn new(recording: &RecordingInfo) -> Self {
        let id = recording.id.to_string();
        let metadata = &recording.metadata;
        Self {
            short_id: short_id(&id).to_string(),
            id,
            title: metadata.title.as_ref().map(ToString::to_string),
            artist: metadata.artist.as_ref().map(ToString::to_string),
            genre: metadata.genre.as_ref().map(ToString::to_string),
            description: metadata.description.as_ref().map(ToString::to_string),
            recorded: recorded_text(recording.recorded.as_ref()),
            length: length_text(recording.duration_ms),
            parts: recording.parts.iter().map(PartRow::new).collect(),
            device: recording.origin.as_ref().map_or_else(
                || "unknown recorder".to_string(),
                |origin| origin.device_name.clone(),
            ),
            cut_short: recording.continuation_missing,
            state: recording.state,
            cover: metadata.cover.as_ref().map(|cover| cover.0.clone()),
        }
    }

    /// The recording line: when, how long, how many parts, from which recorder, which recording.
    pub fn line(&self) -> String {
        let cut_short = if self.cut_short { " (cut short)" } else { "" };
        // What it was called, when someone said (`mdma recordings set --title`).
        let title = self
            .title
            .as_ref()
            .map_or(String::new(), |title| format!("  {title}"));
        // Only the bin lists a purged recording: its audio was deleted for good (`restore` can
        // only bring it back if the original card still holds the files).
        let state = match self.state {
            RecordingState::Purged => "  (purged: audio gone)",
            // A state a newer node reports: shown as it is, never guessed to be one of ours.
            RecordingState::Unknown => "  (unknown state)",
            RecordingState::Active | RecordingState::Binned => "",
        };
        format!(
            "{}  {}  {}  {}  id {}{cut_short}{title}{state}",
            self.recorded,
            self.length,
            plural(self.parts.len(), "part"),
            self.device,
            self.short_id,
        )
    }

    /// The recording line, then its parts.
    pub fn lines(&self) -> Vec<String> {
        std::iter::once(self.line())
            .chain(self.parts.iter().map(PartRow::line))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use library_ipc_protocol::{CanonicalHash, TakeFormat};
    use music_primitives::CoverHash;
    use pretty_assertions::assert_eq;
    use serde_json::json;

    fn part(name: Option<&str>, duration_ms: Option<u64>, stored: Option<StoredAs>) -> PartInfo {
        PartInfo {
            take: CanonicalHash::from_sha256([0xab; 32]),
            original_name: name.map(str::to_string),
            duration_ms,
            stored,
            stored_bytes: stored.map(|_| 1_400_000_000),
            format: stored.map(|_| TakeFormat {
                channels: 2,
                sample_rate: 96_000,
                bits_per_sample: 24,
            }),
            pcm_hash: None,
        }
    }

    fn recording_from(extra: serde_json::Value, parts: Vec<PartInfo>) -> RecordingInfo {
        let duration: Option<u64> = parts.iter().map(|p| p.duration_ms).sum();
        let mut value = json!({
            "id": "1b2c3d4e-5f60-4718-8293-a4b5c6d7e8f9",
            "recorded": {"At": "2026-03-14T23:11:37"},
            "origin": {
                "device": "5b1ce000-0000-4000-8000-000020261201",
                "device_name": "DR-40X",
                "profile": "dr-40x",
                "continuation_missing": false,
            },
            "parts": parts,
            "duration_ms": duration,
            "continuation_missing": false,
        });
        for (key, extra) in extra.as_object().unwrap() {
            value[key] = extra.clone();
        }
        serde_json::from_value(value).unwrap()
    }

    fn two_parts() -> Vec<PartInfo> {
        vec![
            part(
                Some("260314_0099.wav"),
                Some(3_726_000),
                Some(StoredAs::Flac),
            ),
            part(
                Some("260314_0100.wav"),
                Some(1_000_000),
                Some(StoredAs::Wav),
            ),
        ]
    }

    #[test]
    fn a_recording_is_named_by_its_title_else_its_date_else_its_short_id() {
        let titled = recording_from(json!({"metadata": {"title": "Friday night"}}), vec![]);
        assert_eq!(recording_name(&titled), "Friday night");

        let dated = recording_from(json!({}), vec![]);
        assert_eq!(recording_name(&dated), "2026-03-14");

        let bare = recording_from(json!({"recorded": null}), vec![]);
        assert_eq!(recording_name(&bare), "1b2c3d4e");
    }

    #[test]
    fn an_untitled_recording_is_the_line_and_its_parts() {
        let row = RecordingRow::new(&recording_from(json!({}), two_parts()));
        assert_eq!(
            row.lines(),
            [
                "2026-03-14 23:11 (recorder clock)  1h18m  2 parts  DR-40X  id 1b2c3d4e",
                "  260314_0099.wav  1:02:06  FLAC  1.4 GB",
                "  260314_0100.wav  0:16:40  WAV  1.4 GB",
            ]
        );
        assert_eq!(row.title, None);
        assert_eq!(row.state, RecordingState::Active);
    }

    #[test]
    fn a_title_ends_the_line_after_cut_short() {
        let info = recording_from(
            json!({
                "continuation_missing": true,
                "metadata": {"title": "Friday night", "artist": "DJ Roger", "genre": "techno",
                             "description": "the long one"},
            }),
            two_parts(),
        );
        let row = RecordingRow::new(&info);
        assert_eq!(
            row.line(),
            "2026-03-14 23:11 (recorder clock)  1h18m  2 parts  DR-40X  id 1b2c3d4e (cut short)  Friday night"
        );
        assert!(row.cut_short);
        assert_eq!(row.title.as_deref(), Some("Friday night"));
        assert_eq!(row.artist.as_deref(), Some("DJ Roger"));
        assert_eq!(row.genre.as_deref(), Some("techno"));
        assert_eq!(row.description.as_deref(), Some("the long one"));
    }

    #[test]
    fn a_purged_recording_says_its_audio_is_gone() {
        let info = recording_from(json!({"state": "purged"}), two_parts());
        let row = RecordingRow::new(&info);
        assert!(
            row.line().ends_with("id 1b2c3d4e  (purged: audio gone)"),
            "{}",
            row.line()
        );
        assert_eq!(row.state, RecordingState::Purged);
    }

    #[test]
    fn a_binned_recording_reads_like_an_active_one_but_is_marked_in_the_row() {
        let info = recording_from(json!({"state": "binned"}), two_parts());
        let row = RecordingRow::new(&info);
        assert!(row.line().ends_with("id 1b2c3d4e"), "{}", row.line());
        assert_eq!(row.state, RecordingState::Binned);
    }

    #[test]
    fn a_state_from_a_newer_node_is_shown_as_unknown() {
        let info = recording_from(json!({"state": "archived"}), two_parts());
        let row = RecordingRow::new(&info);
        assert!(
            row.line().ends_with("id 1b2c3d4e  (unknown state)"),
            "{}",
            row.line()
        );
        assert_eq!(row.state, RecordingState::Unknown);
    }

    #[test]
    fn what_is_not_known_is_said_not_made_up() {
        let info = recording_from(
            json!({"recorded": null, "origin": null}),
            vec![part(None, None, None)],
        );
        let row = RecordingRow::new(&info);
        assert_eq!(
            row.lines(),
            [
                "date unknown  ?  1 part  unknown recorder  id 1b2c3d4e",
                format!(
                    "  sha256:{} (no import record)  -  ?  ?",
                    &"ab".repeat(32)[..12]
                )
                .as_str(),
            ]
        );
    }

    #[test]
    fn a_date_only_reading_says_the_day() {
        let info = recording_from(json!({"recorded": {"Date": "2026-03-14"}}), two_parts());
        assert!(RecordingRow::new(&info)
            .line()
            .starts_with("2026-03-14 (recorder clock)  1h18m"));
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
    fn the_cover_is_the_hash_the_metadata_states_and_is_not_in_the_json() {
        let hash = format!("sha256:{}", "cd".repeat(32));
        let with = recording_from(json!({"metadata": {"cover": hash}}), two_parts());
        let row = RecordingRow::new(&with);
        assert_eq!(
            row.cover.as_ref().map(CoverHash::as_str),
            Some(hash.as_str())
        );
        // The hash is not the console's to send: it says where the browser gets the image.
        assert!(serde_json::to_value(&row).unwrap().get("cover").is_none());

        let without = recording_from(json!({}), two_parts());
        assert_eq!(RecordingRow::new(&without).cover, None);
    }

    #[test]
    fn the_short_id_is_the_first_eight_characters() {
        assert_eq!(short_id("1b2c3d4e-5f60"), "1b2c3d4e");
        assert_eq!(short_id("abc"), "abc");
    }

    #[test]
    fn the_row_serializes_to_its_shared_shape() {
        let info = recording_from(
            json!({"metadata": {"title": "Friday night"}, "state": "binned"}),
            vec![part(
                Some("260314_0099.wav"),
                Some(3_726_000),
                Some(StoredAs::Flac),
            )],
        );
        assert_eq!(
            serde_json::to_value(RecordingRow::new(&info)).unwrap(),
            json!({
                "id": "1b2c3d4e-5f60-4718-8293-a4b5c6d7e8f9",
                "short_id": "1b2c3d4e",
                "title": "Friday night",
                "artist": null,
                "genre": null,
                "description": null,
                "recorded": "2026-03-14 23:11 (recorder clock)",
                "length": "1h02m",
                "parts": [{
                    "name": "260314_0099.wav",
                    "duration": "1:02:06",
                    "format": "FLAC",
                    "size": "1.4 GB",
                }],
                "device": "DR-40X",
                "cut_short": false,
                "state": "binned",
            })
        );
    }
}
