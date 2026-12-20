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
    /// Whether two exact grids are compared by their beats (ADR-069 §5): the same ms beats over
    /// the track and the same bar phase, not the same anchor and tempo in hundredths. The input
    /// lists every beat to the ms (a stick), so a grid that moves a beat is another grid.
    grid_by_beats: bool,
}

impl Precision {
    /// A rekordbox USB stick: whole ms for every beat, and the tempo of its grid to the nBPM
    /// (ANLZ lists each beat; its stated tempo is in hundredths). Exact grids are compared by
    /// their beats.
    pub const STICK: Self = Self::new(1, 1).by_beats();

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
            grid_by_beats: false,
        }
    }

    /// The same precision, comparing exact grids by their beats.
    pub(crate) const fn by_beats(self) -> Self {
        Self {
            grid_by_beats: true,
            ..self
        }
    }

    /// Are exact grids compared by their beats (see the field)?
    pub(crate) const fn compares_beats(self) -> bool {
        self.grid_by_beats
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
    fn each_input_has_its_method_and_the_precision_follows_from_it() {
        let xml = ImportInput::xml("1");
        let stick = ImportInput::stick("1");
        assert_eq!(xml.method, GridMethod::RekordboxXml);
        assert_eq!(stick.method, GridMethod::RekordboxStick);
        assert_eq!(xml.precision, Precision::of(GridMethod::RekordboxXml));
        assert_eq!(stick.precision, Precision::of(GridMethod::RekordboxStick));
    }
}
