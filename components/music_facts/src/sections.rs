//! The user's phrase sections of a track (#305, ADR-067 §5; Joakim, Ludwig 1854 and 1855): where
//! each phrase starts, as a lattice index of the grid, and its type. One `Sections` fact holds
//! them all, written whole as the user's.

use std::collections::BTreeMap;
use std::fmt;

use music_primitives::{PhraseMove, PhraseStarts};
use serde::{Deserialize, Serialize};

/// The type of a phrase (ADR-067 §5's blocks). Its colour is the page's, not stored.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SectionKind {
    Intro,
    Buildup,
    Breakdown,
    Drop,
    Main,
    Break,
    Outro,
}

impl fmt::Display for SectionKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            SectionKind::Intro => "intro",
            SectionKind::Buildup => "buildup",
            SectionKind::Breakdown => "breakdown",
            SectionKind::Drop => "drop",
            SectionKind::Main => "main",
            SectionKind::Break => "break",
            SectionKind::Outro => "outro",
        })
    }
}

/// One phrase of the user's: it starts a phrase of its type, which runs to the next start or
/// the end of the track.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Section {
    pub kind: SectionKind,
}

/// The user's phrase sections, by the lattice index each starts on: ordered, each beat once,
/// and never empty (no sections is no fact: the last one's retract). On the wire a list,
/// `[{"beat":272,"kind":"drop"},…]`; a list that is empty, whose beats repeat or are not in
/// order, or a section without a known kind, is refused when read.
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

    /// Where the phrases of `sections` start; none without sections. The one way from an
    /// optional `Sections` to its starts (the projection, the wire, the console).
    pub fn starts_of(sections: Option<&Self>) -> PhraseStarts {
        sections.map(Self::starts).unwrap_or_default()
    }

    /// Each start with its section, in order.
    pub fn iter(&self) -> impl Iterator<Item = (i32, Section)> + '_ {
        self.0.iter().map(|(&beat, &section)| (beat, section))
    }

    /// The sections after `phrase_move` (#305 `>`/`<`): the starts are the move's own
    /// (`PhraseMove::applied_to`, the one implementation of it), and the section that started at
    /// `from` starts at `to`.
    pub fn moved(&self, phrase_move: PhraseMove) -> Self {
        let moving = self.0.get(&phrase_move.from).copied();
        Self(
            phrase_move
                .applied_to(&self.starts())
                .iter()
                .filter_map(|beat| {
                    let section = if beat == phrase_move.to {
                        moving
                    } else {
                        self.0.get(&beat).copied()
                    };
                    section.map(|section| (beat, section))
                })
                .collect(),
        )
    }

    /// `sections` (none: the user has none) with a phrase of `kind` starting on `beat`; one that
    /// starts there already takes the kind.
    // newtype: a lattice index, as a CueOnBeat's beat
    pub fn placed(sections: Option<&Self>, beat: i32, kind: SectionKind) -> Self {
        let mut held = sections.map(|s| s.0.clone()).unwrap_or_default();
        held.insert(beat, Section { kind });
        Self(held)
    }

    /// The sections without the one that starts on `beat`; none when it was the last.
    // newtype: a lattice index, as a CueOnBeat's beat
    pub fn removed(&self, beat: i32) -> Option<Self> {
        let mut held = self.0.clone();
        held.remove(&beat);
        (!held.is_empty()).then_some(Self(held))
    }
}

/// The sections a client shows, as a request carries them (#305): a list of `{beat, kind}`, the
/// same as the fact's, where an empty list is no sections (the fact itself is never empty).
/// Used as `#[serde(default, with = "music_facts::sections_list")]` on an `Option<Sections>`.
pub mod sections_list {
    use super::{SectionEntry, Sections};
    use serde::{de::Error as _, Deserialize, Deserializer, Serialize, Serializer};

    pub fn serialize<S: Serializer>(
        sections: &Option<Sections>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        match sections {
            Some(sections) => sections.serialize(serializer),
            None => Vec::<SectionEntry>::new().serialize(serializer),
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<Sections>, D::Error> {
        let entries = Vec::<SectionEntry>::deserialize(deserializer)?;
        if entries.is_empty() {
            return Ok(None);
        }
        Sections::try_from(entries)
            .map(Some)
            .map_err(D::Error::custom)
    }
}

impl fmt::Display for Sections {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Sections:")?;
        for (i, (beat, section)) in self.0.iter().enumerate() {
            let sep = if i == 0 { " " } else { ", " };
            write!(f, "{sep}{} on beat {beat}", section.kind)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    fn on(beats: &[(i32, SectionKind)]) -> Sections {
        Sections(
            beats
                .iter()
                .map(|&(b, kind)| (b, Section { kind }))
                .collect(),
        )
    }

    use SectionKind::{Breakdown, Drop, Intro};

    #[test]
    fn sections_are_a_list_of_beats_and_kinds_in_order() {
        let sections = on(&[(336, Drop), (272, Breakdown)]);
        let json = serde_json::to_string(&sections).unwrap();
        assert_eq!(
            json,
            r#"[{"beat":272,"kind":"breakdown"},{"beat":336,"kind":"drop"}]"#
        );
        assert_eq!(serde_json::from_str::<Sections>(&json).unwrap(), sections);
        assert_eq!(sections.starts().iter().collect::<Vec<_>>(), vec![272, 336]);
    }

    #[test]
    fn every_kind_has_its_wire_name() {
        let names: Vec<String> = [
            SectionKind::Intro,
            SectionKind::Buildup,
            SectionKind::Breakdown,
            SectionKind::Drop,
            SectionKind::Main,
            SectionKind::Break,
            SectionKind::Outro,
        ]
        .iter()
        .map(|k| {
            let wire = serde_json::to_string(k).unwrap();
            assert_eq!(wire, format!("\"{k}\""));
            k.to_string()
        })
        .collect();
        assert_eq!(
            names,
            [
                "intro",
                "buildup",
                "breakdown",
                "drop",
                "main",
                "break",
                "outro"
            ]
        );
    }

    #[test]
    fn an_empty_repeated_unsorted_or_kindless_list_is_refused() {
        for bad in [
            "[]",
            r#"[{"beat":272,"kind":"drop"},{"beat":272,"kind":"drop"}]"#,
            r#"[{"beat":336,"kind":"drop"},{"beat":272,"kind":"drop"}]"#,
            r#"[{"beat":272}]"#,
            r#"[{"beat":272,"kind":"verse"}]"#,
        ] {
            assert!(
                serde_json::from_str::<Sections>(bad).is_err(),
                "{bad} was read"
            );
        }
    }

    /// ADR-053: a later field of a section (a label) is skipped by this reader.
    #[test]
    fn a_later_field_of_a_section_is_skipped() {
        let later = r#"[{"beat":272,"kind":"drop","label":"big one"}]"#;
        assert_eq!(
            serde_json::from_str::<Sections>(later).unwrap(),
            on(&[(272, Drop)])
        );
    }

    #[test]
    fn a_move_keeps_the_kind_of_the_start_it_moves() {
        let moved = on(&[(80, Drop), (160, Intro)]).moved(PhraseMove { from: 80, to: 96 });
        assert_eq!(moved, on(&[(96, Drop), (160, Intro)]));
    }

    #[test]
    fn placing_adds_a_start_or_changes_its_kind() {
        assert_eq!(Sections::placed(None, 8, Intro), on(&[(8, Intro)]));
        let two = Sections::placed(Some(&on(&[(8, Intro)])), 272, Drop);
        assert_eq!(two, on(&[(8, Intro), (272, Drop)]));
        assert_eq!(
            Sections::placed(Some(&two), 272, Breakdown),
            on(&[(8, Intro), (272, Breakdown)])
        );
    }

    /// What a client sends: the same list, an empty one for none; a bad list is refused.
    #[test]
    fn a_clients_sections_are_the_list_and_empty_is_none() {
        #[derive(Debug, Serialize, Deserialize, PartialEq)]
        struct Seen {
            #[serde(default, with = "sections_list")]
            sections: Option<Sections>,
        }
        let two = Seen {
            sections: Some(on(&[(272, Drop), (336, Drop)])),
        };
        let json = serde_json::to_string(&two).unwrap();
        assert_eq!(
            json,
            r#"{"sections":[{"beat":272,"kind":"drop"},{"beat":336,"kind":"drop"}]}"#
        );
        assert_eq!(serde_json::from_str::<Seen>(&json).unwrap(), two);
        let none = Seen { sections: None };
        assert_eq!(serde_json::to_string(&none).unwrap(), r#"{"sections":[]}"#);
        assert_eq!(
            serde_json::from_str::<Seen>(r#"{"sections":[]}"#).unwrap(),
            none
        );
        assert_eq!(serde_json::from_str::<Seen>("{}").unwrap(), none);
        assert!(serde_json::from_str::<Seen>(r#"{"sections":[272]}"#).is_err());
        assert_eq!(Sections::starts_of(None), PhraseStarts::default());
        assert_eq!(
            Sections::starts_of(two.sections.as_ref())
                .iter()
                .collect::<Vec<_>>(),
            vec![272, 336]
        );
    }

    #[test]
    fn removing_the_last_start_leaves_none() {
        let two = on(&[(8, Intro), (272, Drop)]);
        assert_eq!(two.removed(8), Some(on(&[(272, Drop)])));
        assert_eq!(on(&[(272, Drop)]).removed(272), None);
    }
}
