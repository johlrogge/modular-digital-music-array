//! The beat grid a preview clicks along with, as it crosses the wire.
//!
//! A [`Click`] is a [`BeatGrid`] (the one home of the beat arithmetic) in the wire form the
//! library's grid fact has: whole milliseconds, hundredths of a BPM and beats per bar. It is
//! checked when it is read, so a tempo out of range or a bar of no beats is refused there and
//! nothing downstream has to cope with it.

use std::num::NonZeroU8;

use music_primitives::{BeatGrid, Bpm};
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Why a click's grid is not one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum ClickError {
    #[error("the tempo {0} (hundredths of a BPM) is out of range")]
    Tempo(u32),
    #[error("a bar of no beats has nothing to click")]
    NoBeats,
}

/// The grid a preview ticks along with. Beat 1 of each bar is the grid's `beat_one` and every
/// `beats_per_bar` beats from it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "ClickWire", into = "ClickWire")]
pub struct Click(BeatGrid);

#[derive(Serialize, Deserialize)]
struct ClickWire {
    first_beat_ms: i32,
    bpm_hundredths: u32,
    beats_per_bar: u8,
    /// The lattice index of beat 1 (ADR-059 §1). Absent is 0, so a click from a node that
    /// predates it reads as before, and one with beat 1 on beat 0 writes as before.
    #[serde(default, skip_serializing_if = "is_zero")]
    beat_one: i32,
}

fn is_zero(n: &i32) -> bool {
    *n == 0
}

impl Click {
    /// A click along the grid anchored at `first_beat_ms` with `bpm_hundredths` and
    /// `beats_per_bar`, refused when either is no grid.
    pub fn try_new(
        first_beat_ms: i32,
        bpm_hundredths: u32,
        beats_per_bar: u8,
    ) -> Result<Self, ClickError> {
        let bpm = Bpm::try_from(bpm_hundredths).map_err(|_| ClickError::Tempo(bpm_hundredths))?;
        let beats = NonZeroU8::new(beats_per_bar).ok_or(ClickError::NoBeats)?;
        Ok(Self(BeatGrid::new(first_beat_ms, bpm, beats)))
    }

    /// The grid to click along with.
    pub fn grid(&self) -> BeatGrid {
        self.0
    }
}

impl From<BeatGrid> for Click {
    fn from(grid: BeatGrid) -> Self {
        Self(grid)
    }
}

impl TryFrom<ClickWire> for Click {
    type Error = ClickError;

    fn try_from(wire: ClickWire) -> Result<Self, ClickError> {
        Self::try_new(wire.first_beat_ms, wire.bpm_hundredths, wire.beats_per_bar)
            .map(|click| Self(click.0.with_beat_one(wire.beat_one)))
    }
}

impl From<Click> for ClickWire {
    fn from(click: Click) -> Self {
        Self {
            first_beat_ms: click.0.first_beat_ms(),
            bpm_hundredths: click.0.bpm().as_hundredths(),
            beats_per_bar: click.0.beats_per_bar().get(),
            beat_one: click.0.beat_one(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn a_click_is_made_from_a_beat_grid_and_is_plain_numbers_on_the_wire() {
        let grid = BeatGrid::new(
            250,
            Bpm::try_from(12_800).unwrap(),
            NonZeroU8::new(3).unwrap(),
        );
        let click = Click::from(grid);
        assert_eq!(click, Click::try_new(250, 12_800, 3).unwrap());
        assert_eq!(click.grid(), grid);
        let json = serde_json::to_string(&click).unwrap();
        assert_eq!(
            json,
            r#"{"first_beat_ms":250,"bpm_hundredths":12800,"beats_per_bar":3}"#
        );
        assert_eq!(serde_json::from_str::<Click>(&json).unwrap(), click);
    }

    #[test]
    fn beat_one_crosses_the_wire_only_when_it_is_not_zero() {
        let click = Click::from(
            Click::try_new(250, 12_800, 4)
                .unwrap()
                .grid()
                .with_beat_one(-3),
        );
        let json = serde_json::to_string(&click).unwrap();
        assert_eq!(
            json,
            r#"{"first_beat_ms":250,"bpm_hundredths":12800,"beats_per_bar":4,"beat_one":-3}"#
        );
        let back = serde_json::from_str::<Click>(&json).unwrap();
        assert_eq!(back, click);
        assert_eq!(back.grid().beat_one(), -3);
        // An older wire (no beat_one) reads as beat 1 on beat 0.
        let old = r#"{"first_beat_ms":250,"bpm_hundredths":12800,"beats_per_bar":4}"#;
        assert_eq!(
            serde_json::from_str::<Click>(old)
                .unwrap()
                .grid()
                .beat_one(),
            0
        );
    }

    #[test]
    fn a_negative_anchor_crosses_the_wire() {
        let click = Click::try_new(-5, 12_000, 4).unwrap();
        let json = serde_json::to_string(&click).unwrap();
        assert_eq!(
            json,
            r#"{"first_beat_ms":-5,"bpm_hundredths":12000,"beats_per_bar":4}"#
        );
        assert_eq!(serde_json::from_str::<Click>(&json).unwrap(), click);
    }

    #[test]
    fn a_grid_that_is_none_is_refused_when_read() {
        let read = |json: &str| serde_json::from_str::<Click>(json);
        assert!(read(r#"{"first_beat_ms":0,"bpm_hundredths":0,"beats_per_bar":4}"#).is_err());
        assert!(read(r#"{"first_beat_ms":0,"bpm_hundredths":1999,"beats_per_bar":4}"#).is_err());
        assert!(read(r#"{"first_beat_ms":0,"bpm_hundredths":100000,"beats_per_bar":4}"#).is_err());
        assert!(read(r#"{"first_beat_ms":0,"bpm_hundredths":12000,"beats_per_bar":0}"#).is_err());
        assert!(read(r#"{"first_beat_ms":0,"bpm_hundredths":12000}"#).is_err());
        assert!(read(r#"{"first_beat_ms":0,"bpm_hundredths":12000,"beats_per_bar":4}"#).is_ok());
        assert_eq!(Click::try_new(0, 0, 4), Err(ClickError::Tempo(0)));
        assert_eq!(Click::try_new(0, 12_000, 0), Err(ClickError::NoBeats));
    }
}
