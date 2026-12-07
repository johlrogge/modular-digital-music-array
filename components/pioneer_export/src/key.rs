//! The key as the stick spells it (ADR-045 item 3, Decided: standard notation, not Camelot).
//!
//! The one place that decides the spelling. It is `Key::to_short_flat` (`Abm`, `C`, `Bb`): the
//! only keys rekordbox's own export (cdj-media's `rekordbox-hw1` fixture) was seen to write in
//! standard notation are `Abm` and `C`. If hardware shows rekordbox spells another key
//! differently (`F#m` for `Gbm`), the table in the tests is what to change.

use library_ipc_protocol::Key;

/// The text of `key` in the stick's `export.pdb`.
pub fn key_text(key: &Key) -> String {
    key.to_short_flat()
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn all_24_keys_have_their_standard_spelling() {
        let want = [
            "Cm", "Dbm", "Dm", "Ebm", "Em", "Fm", "Gbm", "Gm", "Abm", "Am", "Bbm", "Bm", "C", "Db",
            "D", "Eb", "E", "F", "Gb", "G", "Ab", "A", "Bb", "B",
        ];
        // `Key::all`: the minor keys, then the major keys, each chromatic from C.
        let got: Vec<String> = Key::all().map(|key| key_text(&key)).collect();
        assert_eq!(got, want);
    }

    #[test]
    fn the_spellings_rekordbox_wrote_in_the_hw1_fixture_are_kept() {
        assert_eq!(key_text(&"Abm".parse().unwrap()), "Abm");
        assert_eq!(key_text(&"C".parse().unwrap()), "C");
    }
}
