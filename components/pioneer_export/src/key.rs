//! The key as the stick spells it (ADR-045 item 3, amended 2026-12-07: `--key-notation`,
//! default Camelot).
//!
//! The one place that decides the spelling. `Standard` is `Key::to_short_flat` (`Abm`, `C`,
//! `Bb`): the only keys rekordbox's own export (cdj-media's `rekordbox-hw1` fixture) was seen to
//! write in standard notation are `Abm` and `C`. If hardware shows rekordbox spells another key
//! differently (`F#m` for `Gbm`), the table in the tests is what to change. `Camelot` and
//! `OpenKey` are music_primitives' own conversions.

use std::fmt;

use library_ipc_protocol::Key;

/// How a key is spelled on the stick.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum KeyNotation {
    /// `8A`, `8B`.
    #[default]
    Camelot,
    /// Short with flats: `Abm`, `Bb`.
    Standard,
    /// `6m`, `1d`.
    OpenKey,
}

impl fmt::Display for KeyNotation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Camelot => "camelot",
            Self::Standard => "standard",
            Self::OpenKey => "open-key",
        })
    }
}

/// The text of `key` in the stick's `export.pdb`.
pub fn key_text(key: &Key, notation: KeyNotation) -> String {
    match notation {
        KeyNotation::Camelot => key.to_camelot(),
        KeyNotation::Standard => key.to_short_flat(),
        KeyNotation::OpenKey => key.to_open_key(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    #[rstest::rstest]
    #[case("Am", "8A", "Am", "1m")]
    #[case("Abm", "1A", "Abm", "6m")]
    #[case("C", "8B", "C", "1d")]
    fn each_notation_spells_a_key_by_the_music_primitives_tables(
        #[case] key: &str,
        #[case] camelot: &str,
        #[case] standard: &str,
        #[case] open_key: &str,
    ) {
        let key: Key = key.parse().unwrap();
        assert_eq!(key_text(&key, KeyNotation::Camelot), camelot);
        assert_eq!(key_text(&key, KeyNotation::Standard), standard);
        assert_eq!(key_text(&key, KeyNotation::OpenKey), open_key);
        assert_eq!(key_text(&key, KeyNotation::Camelot), key.to_camelot());
        assert_eq!(key_text(&key, KeyNotation::OpenKey), key.to_open_key());
    }

    #[test]
    fn the_notation_is_named_in_the_summary_words() {
        assert_eq!(KeyNotation::default(), KeyNotation::Camelot);
        assert_eq!(KeyNotation::Camelot.to_string(), "camelot");
        assert_eq!(KeyNotation::Standard.to_string(), "standard");
        assert_eq!(KeyNotation::OpenKey.to_string(), "open-key");
    }

    #[test]
    fn all_24_keys_have_their_standard_spelling() {
        let want = [
            "Cm", "Dbm", "Dm", "Ebm", "Em", "Fm", "Gbm", "Gm", "Abm", "Am", "Bbm", "Bm", "C", "Db",
            "D", "Eb", "E", "F", "Gb", "G", "Ab", "A", "Bb", "B",
        ];
        // `Key::all`: the minor keys, then the major keys, each chromatic from C.
        let got: Vec<String> = Key::all()
            .map(|key| key_text(&key, KeyNotation::Standard))
            .collect();
        assert_eq!(got, want);
    }

    #[test]
    fn the_spellings_rekordbox_wrote_in_the_hw1_fixture_are_kept() {
        assert_eq!(
            key_text(&"Abm".parse().unwrap(), KeyNotation::Standard),
            "Abm"
        );
        assert_eq!(key_text(&"C".parse().unwrap(), KeyNotation::Standard), "C");
    }
}
