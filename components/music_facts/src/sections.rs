//! The user's own phrase sections of a track (#305, ADR-067 §5): where each phrase starts, as a
//! lattice index of the grid. One `Sections` fact holds them all, written whole as the user's.

use std::collections::BTreeMap;
use std::fmt;

use music_primitives::{PhraseMove, PhraseStarts};
use serde::{Deserialize, Serialize};

/// One phrase section of the user's. It has no fields yet: it only starts a phrase. A block
/// (Intro, Drop, ...) comes later as an optional field, which older readers skip.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Section {}

/// The user's phrase sections, by the lattice index each starts on: ordered, each beat once,
/// and never empty (no sections is no fact: the last one's retract). On the wire a list,
/// `[{"beat":272},{"beat":336}]`; a list that is empty, or whose beats repeat or are not in
/// order, is refused when read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "Vec<SectionEntry>", into = "Vec<SectionEntry>")]
pub struct Sections(BTreeMap<i32, Section>);

/// One section on the wire: its beat and its fields.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
struct SectionEntry {
    // newtype: a lattice index, as a CueOnBeat's beat
    beat: i32,
    #[serde(flatten)]
    section: Section,
}

/// Why a list is not the user's sections.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum SectionsError {
    #[error("sections are never empty: no sections is no fact")]
    Empty,
    #[error("sections are listed by their beats in order, each beat once")]
    NotInOrder,
}

impl TryFrom<Vec<SectionEntry>> for Sections {
    type Error = SectionsError;

    fn try_from(entries: Vec<SectionEntry>) -> Result<Self, Self::Error> {
        if entries.is_empty() {
            return Err(SectionsError::Empty);
        }
        if entries.windows(2).any(|w| w[0].beat >= w[1].beat) {
            return Err(SectionsError::NotInOrder);
        }
        Ok(Self(
            entries.into_iter().map(|e| (e.beat, e.section)).collect(),
        ))
    }
}

impl From<Sections> for Vec<SectionEntry> {
    fn from(sections: Sections) -> Self {
        sections
            .0
            .into_iter()
            .map(|(beat, section)| SectionEntry { beat, section })
            .collect()
    }
}

impl Sections {
    /// Where the phrases start, in order.
    pub fn starts(&self) -> PhraseStarts {
        self.0.keys().copied().collect()
    }

    /// The sections after `phrase_move` (#305 `>`/`<`) of `sections` (none: the user has none):
    /// the section that started at `from` starts at `to`, or an unnamed one is made there, and
    /// the pinned start of the cursor's phrase is an unnamed one.
    pub fn moved(sections: Option<&Self>, phrase_move: PhraseMove) -> Self {
        let mut held = sections.map(|s| s.0.clone()).unwrap_or_default();
        let section = phrase_move
            .from
            .and_then(|from| held.remove(&from))
            .unwrap_or_default();
        if let Some(pin) = phrase_move.pin {
            held.entry(pin).or_default();
        }
        held.insert(phrase_move.to, section);
        Self(held)
    }
}

impl fmt::Display for Sections {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Sections on beats")?;
        for (i, beat) in self.0.keys().enumerate() {
            write!(f, "{}{beat}", if i == 0 { " " } else { ", " })?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    fn on(beats: &[i32]) -> Sections {
        Sections(beats.iter().map(|&b| (b, Section {})).collect())
    }

    #[test]
    fn sections_are_a_list_of_beats_in_order() {
        let sections = on(&[336, 272]);
        let json = serde_json::to_string(&sections).unwrap();
        assert_eq!(json, r#"[{"beat":272},{"beat":336}]"#);
        assert_eq!(serde_json::from_str::<Sections>(&json).unwrap(), sections);
        assert_eq!(sections.starts().iter().collect::<Vec<_>>(), vec![272, 336]);
    }

    #[test]
    fn an_empty_repeated_or_unsorted_list_is_refused() {
        for bad in [
            "[]",
            r#"[{"beat":272},{"beat":272}]"#,
            r#"[{"beat":336},{"beat":272}]"#,
        ] {
            assert!(
                serde_json::from_str::<Sections>(bad).is_err(),
                "{bad} was read"
            );
        }
    }

    /// ADR-053: a later field of a section (a block) is skipped by this reader.
    #[test]
    fn a_later_field_of_a_section_is_skipped() {
        let later = r#"[{"beat":272,"block":"drop"}]"#;
        assert_eq!(serde_json::from_str::<Sections>(later).unwrap(), on(&[272]));
    }

    #[test]
    fn a_move_keeps_the_section_and_a_new_start_is_unnamed() {
        let moved = Sections::moved(
            Some(&on(&[80, 160])),
            PhraseMove {
                from: Some(80),
                to: 96,
                pin: None,
            },
        );
        assert_eq!(moved, on(&[96, 160]));
        assert_eq!(
            Sections::moved(
                None,
                PhraseMove {
                    from: None,
                    to: 8,
                    pin: Some(4),
                }
            ),
            on(&[4, 8])
        );
    }
}
