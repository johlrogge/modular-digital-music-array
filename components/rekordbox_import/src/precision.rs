//! How finely an input states its facts, and the source it writes them as.

use library_ipc_client::{Bpm, FactSource};
use music_facts::{CueKind, GridMethod};

/// How finely one input states times and tempos (ADR-057 decision 8). The one rule
/// of every comparison in [`apply_import`](crate::apply_import): the incoming value is compared with the
/// current fact rounded to the incoming precision; equal means current, and nothing
/// is written. Nothing here is specific to a source: each input declares its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Precision {
    /// The step of a time (a beat, a cue position, a loop length), in ms.
    time_step_ms: u32,
    /// The step of a tempo, in hundredths of a BPM.
    bpm_step_hundredths: u32,
}

impl Precision {
    /// A rekordbox USB stick: whole ms, hundredths of a BPM (ANLZ holds nothing finer).
    pub const STICK: Self = Self::new(1, 1);

    /// A rekordbox XML export: `Inizio` and `Start` with 3 decimals of seconds (1 ms),
    /// `Bpm` with 2 decimals (hundredths). These are the decimals this repository's
    /// writer and parser fixtures use, which follow rekordbox's own XML; no real
    /// rekordbox export is checked in to measure them on (ADR-057 names the
    /// `CDJ_RB_HW1` pair for that). If measuring shows fewer decimals, only this
    /// constant changes.
    pub const XML: Self = Self::new(1, 1);

    /// The precision of the data a method yields: the one place it is derived.
    pub const fn of(method: GridMethod) -> Self {
        match method {
            GridMethod::RekordboxStick => Self::STICK,
            GridMethod::RekordboxXml => Self::XML,
        }
    }

    pub(crate) const fn new(time_step_ms: u32, bpm_step_hundredths: u32) -> Self {
        assert!(time_step_ms > 0 && bpm_step_hundredths > 0);
        Self {
            time_step_ms,
            bpm_step_hundredths,
        }
    }

    /// `value` at the nearest multiple of `step` (halves round up).
    fn round(value: u32, step: u32) -> u32 {
        let step = u64::from(step);
        let rounded = (u64::from(value) + step / 2) / step * step;
        u32::try_from(rounded).unwrap_or(u32::MAX)
    }

    /// Is the `current` time the `incoming` one, at this precision?
    pub(crate) fn same_ms(self, incoming: u32, current: u32) -> bool {
        incoming == Self::round(current, self.time_step_ms)
    }

    /// Is the `current` grid anchor (which may be negative, ADR-059) the `incoming` one, at
    /// this precision?
    pub(crate) fn same_anchor_ms(self, incoming: i32, current: i32) -> bool {
        let step = i64::from(self.time_step_ms);
        let rounded = (i64::from(current) + step / 2).div_euclid(step) * step;
        i64::from(incoming) == rounded
    }

    /// Is the `current` tempo the `incoming` one, at this precision?
    pub(crate) fn same_bpm(self, incoming: Bpm, current: Bpm) -> bool {
        incoming.as_hundredths() == Self::round(current.as_hundredths(), self.bpm_step_hundredths)
    }

    /// Is the `current` cue kind the `incoming` one (a loop by its length), at this
    /// precision?
    pub(crate) fn same_cue_kind(self, incoming: &CueKind, current: &CueKind) -> bool {
        match (incoming, current) {
            (CueKind::Loop { length_ms: new }, CueKind::Loop { length_ms: old }) => {
                self.same_ms(*new, *old)
            }
            (CueKind::Memory, CueKind::Memory) | (CueKind::Hot, CueKind::Hot) => true,
            _ => false,
        }
    }
}

/// How many hot cues a rekordbox stick holds (A to C).
const STICK_HOT_CUES: u8 = 3;

/// What the input stage tells the apply stage about its input: the source its facts
/// are written as (ADR-057 decision 3) and how precisely it states them (decision 8).
#[derive(Debug, Clone)]
pub struct ImportInput {
    pub(crate) source: FactSource,
    /// How the input's beat grids were obtained: stamped on every grid written.
    pub(crate) method: GridMethod,
    pub(crate) precision: Precision,
}

impl ImportInput {
    /// Both rekordbox inputs write the one `rekordbox_source`; they differ in method,
    /// and the precision follows from the method.
    fn rekordbox(writer_version: &str, method: GridMethod) -> Self {
        Self {
            source: library_ipc_client::rekordbox_source(writer_version),
            method,
            precision: Precision::of(method),
        }
    }

    /// Can this input state a cue in `slot` (a hot cue's index, none for a memory cue)? A stick
    /// holds hot cues A to C only (ADR-057), so a cue it does not carry in D to H is one it
    /// cannot say, not one it dropped: an import restating rekordbox's cues leaves it alone.
    pub(crate) fn states_slot(&self, slot: Option<u8>) -> bool {
        match self.method {
            GridMethod::RekordboxStick => !slot.is_some_and(|slot| slot >= STICK_HOT_CUES),
            GridMethod::RekordboxXml => true,
        }
    }

    /// A rekordbox XML export, written as `rekordbox_source` of `writer_version`.
    pub fn xml(writer_version: &str) -> Self {
        Self::rekordbox(writer_version, GridMethod::RekordboxXml)
    }

    /// A rekordbox USB stick, written as `rekordbox_source` of `writer_version`, the
    /// same source as the XML input (one rekordbox source; ADR-057).
    pub fn stick(writer_version: &str) -> Self {
        Self::rekordbox(writer_version, GridMethod::RekordboxStick)
    }
}

#[cfg(test)]
mod input_tests {
    use super::*;

    #[test]
    fn xml_and_stick_inputs_write_the_same_rekordbox_source() {
        let xml = ImportInput::xml("1");
        let stick = ImportInput::stick("2");
        assert!(xml.source.same_source(&stick.source));
        assert!(xml
            .source
            .same_source(&library_ipc_client::rekordbox_source("0")));
    }

    #[test]
    fn a_stick_states_hot_cues_a_to_c_and_memory_cues_and_the_xml_every_slot() {
        let stick = ImportInput::stick("1");
        let xml = ImportInput::xml("1");
        for slot in [None, Some(0), Some(2)] {
            assert!(stick.states_slot(slot), "{slot:?}");
        }
        for slot in [Some(3), Some(7)] {
            assert!(!stick.states_slot(slot), "{slot:?}");
            assert!(xml.states_slot(slot), "{slot:?}");
        }
    }

    #[test]
    fn each_input_has_its_method_and_the_precision_follows_from_it() {
        let xml = ImportInput::xml("1");
        let stick = ImportInput::stick("1");
        assert_eq!(xml.method, GridMethod::RekordboxXml);
        assert_eq!(stick.method, GridMethod::RekordboxStick);
        assert_eq!(xml.precision, Precision::of(GridMethod::RekordboxXml));
        assert_eq!(stick.precision, Precision::of(GridMethod::RekordboxStick));
    }
}
