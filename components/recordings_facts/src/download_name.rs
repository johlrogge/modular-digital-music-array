//! The name a recording's export is saved under when it is downloaded (ADR-039 §9.1).
//!
//! One function, for the console (which says it in `Content-Disposition`) and the CLI (which
//! names the file it writes), so a download is called the same whoever fetched it.

use crate::facts::{RecordedReading, RecordingMetadata};

/// The most bytes of the name before its extension. File systems allow 255 bytes in all.
const MAX_STEM_BYTES: usize = 150;

/// `<artist> - <title>.<extension>`, or `<title>.<extension>` without an artist. A recording
/// with no title is `recording-<date>`, the date being the stated one or else the day on the
/// recorder's clock (just `recording` when neither is known), with the artist before it when
/// there is one.
///
/// What a file system or a person may trip on is replaced by `_`: path separators, characters
/// Windows refuses and control characters. Other letters, accented ones too, stay.
pub fn download_file_name(
    metadata: &RecordingMetadata,
    recorded: Option<&RecordedReading>,
    extension: &str,
) -> String {
    let date = metadata.date.or_else(|| recorded.map(RecordedReading::day));
    let untitled = || match date {
        Some(date) => format!("recording-{date}"),
        None => "recording".to_string(),
    };
    let stem = match (&metadata.artist, &metadata.title) {
        (Some(artist), Some(title)) => format!("{artist} - {title}"),
        (None, Some(title)) => title.to_string(),
        (Some(artist), None) => format!("{artist} - {}", untitled()),
        (None, None) => untitled(),
    };
    format!("{}.{extension}", safe_stem(&stem))
}

fn safe_stem(text: &str) -> String {
    let replaced: String = text
        .chars()
        .map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .collect();
    // No hidden file, and no space or dot at the ends (Windows drops them).
    let trimmed = replaced.trim_matches(|c: char| c == '.' || c.is_whitespace());
    let mut end = trimmed.len().min(MAX_STEM_BYTES);
    while !trimmed.is_char_boundary(end) {
        end -= 1;
    }
    let stem = trimmed[..end].trim_end();
    if stem.is_empty() {
        "recording".to_string()
    } else {
        stem.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    fn metadata(
        title: Option<&str>,
        artist: Option<&str>,
        date: Option<&str>,
    ) -> RecordingMetadata {
        RecordingMetadata {
            title: title.map(|t| t.parse().unwrap()),
            artist: artist.map(|a| a.parse().unwrap()),
            date: date.map(|d| d.parse().unwrap()),
            ..RecordingMetadata::default()
        }
    }

    fn recorded() -> RecordedReading {
        RecordedReading::Date("2026-03-14".parse().unwrap())
    }

    #[test]
    fn artist_and_title_make_the_name() {
        assert_eq!(
            download_file_name(
                &metadata(Some("Friday night"), Some("DJ Roger"), None),
                None,
                "flac"
            ),
            "DJ Roger - Friday night.flac"
        );
        assert_eq!(
            download_file_name(&metadata(Some("Friday night"), None, None), None, "mp3"),
            "Friday night.mp3"
        );
    }

    #[test]
    fn without_a_title_the_name_is_the_date_stated_or_else_the_recorders() {
        let nothing = metadata(None, None, None);
        assert_eq!(
            download_file_name(&nothing, Some(&recorded()), "flac"),
            "recording-2026-03-14.flac"
        );
        assert_eq!(
            download_file_name(
                &metadata(None, None, Some("2026-04-01")),
                Some(&recorded()),
                "flac"
            ),
            "recording-2026-04-01.flac",
            "a stated date wins"
        );
        assert_eq!(download_file_name(&nothing, None, "wav"), "recording.wav");
        assert_eq!(
            download_file_name(
                &metadata(None, Some("DJ Roger"), None),
                Some(&recorded()),
                "flac"
            ),
            "DJ Roger - recording-2026-03-14.flac"
        );
    }

    #[test]
    fn letters_of_any_language_stay_and_what_a_file_system_refuses_goes() {
        assert_eq!(
            download_file_name(
                &metadata(Some("Jóga – live"), Some("Björk"), None),
                None,
                "flac"
            ),
            "Björk - Jóga – live.flac"
        );
        assert_eq!(
            download_file_name(
                &metadata(Some("a/b\\c:d*e?f\"g<h>i|j"), None, None),
                None,
                "flac"
            ),
            "a_b_c_d_e_f_g_h_i_j.flac"
        );
        assert_eq!(
            download_file_name(&metadata(Some("..hidden. "), None, None), None, "flac"),
            "hidden.flac"
        );
    }

    #[test]
    fn a_long_name_is_cut_at_a_character_and_a_name_of_nothing_is_recording() {
        let long = "é".repeat(150);
        let name = download_file_name(&metadata(Some(&long), None, None), None, "flac");
        let stem = name.strip_suffix(".flac").unwrap();
        assert!(stem.len() <= MAX_STEM_BYTES, "{}", stem.len());
        assert!(stem.chars().all(|c| c == 'é'));
        assert_eq!(
            download_file_name(&metadata(Some("..."), None, None), None, "flac"),
            "recording.flac"
        );
    }
}
