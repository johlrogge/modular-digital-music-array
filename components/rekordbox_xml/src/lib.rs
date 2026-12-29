//! Rekordbox XML export utilities.
//!
//! Generates Pioneer Rekordbox-compatible XML library files for import
//! via Rekordbox File → Import Library.
// =============================================================================
// tonality module — converts MDMA Key to Camelot notation
// =============================================================================

pub mod tonality {
    use music_primitives::Key;

    /// Convert an MDMA Key to Camelot notation string (e.g. "8B", "8A").
    pub fn key_to_tonality(key: &Key) -> String {
        key.to_camelot()
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use music_primitives::Key;

        #[test]
        fn c_major_is_8b() {
            let key = Key::from_traditional("C Major").unwrap();
            assert_eq!(key_to_tonality(&key), "8B");
        }

        #[test]
        fn a_minor_is_8a() {
            let key = Key::from_traditional("A Minor").unwrap();
            assert_eq!(key_to_tonality(&key), "8A");
        }

        #[test]
        fn g_major_is_9b() {
            let key = Key::from_traditional("G Major").unwrap();
            assert_eq!(key_to_tonality(&key), "9B");
        }

        #[test]
        fn e_minor_is_9a() {
            let key = Key::from_traditional("E Minor").unwrap();
            assert_eq!(key_to_tonality(&key), "9A");
        }
    }
}

// =============================================================================
// kind module — maps file extension to Rekordbox "Kind" string
// =============================================================================

pub mod kind {
    /// Map a file extension (lowercase, without dot) to a Rekordbox Kind string.
    pub fn ext_to_kind(ext: &str) -> &'static str {
        match ext {
            "aiff" | "aif" => "AIFF File",
            "wav" => "WAV File",
            "flac" => "FLAC File",
            "mp3" => "MP3 File",
            "ogg" => "OGG File",
            "opus" => "OPUS File",
            "m4a" => "M4A File",
            _ => "Unknown File",
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use rstest::rstest;

        #[rstest]
        #[case("aiff", "AIFF File")]
        #[case("aif", "AIFF File")]
        #[case("wav", "WAV File")]
        #[case("flac", "FLAC File")]
        #[case("mp3", "MP3 File")]
        #[case("ogg", "OGG File")]
        #[case("opus", "OPUS File")]
        #[case("m4a", "M4A File")]
        #[case("xyz", "Unknown File")]
        #[case("", "Unknown File")]
        fn ext_to_kind_maps_correctly(#[case] ext: &str, #[case] expected: &str) {
            assert_eq!(ext_to_kind(ext), expected);
        }
    }
}

// =============================================================================
// path_uri module — converts filesystem paths to file://localhost/ URIs
// =============================================================================

pub mod path_uri {
    /// Convert a filesystem path to a Rekordbox-compatible file URI.
    ///
    /// Produces `file://localhost/<encoded-path>` with forward slashes.
    /// Percent-encodes: space→`%20`, `#`→`%23`, `?`→`%3F`, `%`→`%25`,
    /// `&`→`%26`, `'`→`%27`, `[`→`%5B`, `]`→`%5D`.
    pub fn path_to_file_uri(path: &std::path::Path) -> String {
        let path_str = path.to_string_lossy();
        // Use forward slashes
        let forward_slashes = path_str.replace('\\', "/");
        let encoded = percent_encode(&forward_slashes);
        format!("file://localhost{}", encoded)
    }

    fn percent_encode(s: &str) -> String {
        let mut out = String::with_capacity(s.len());
        for ch in s.chars() {
            match ch {
                '%' => out.push_str("%25"),
                ' ' => out.push_str("%20"),
                '#' => out.push_str("%23"),
                '?' => out.push_str("%3F"),
                '&' => out.push_str("%26"),
                '\'' => out.push_str("%27"),
                '[' => out.push_str("%5B"),
                ']' => out.push_str("%5D"),
                c => out.push(c),
            }
        }
        out
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use pretty_assertions::assert_eq;
        use std::path::Path;

        #[test]
        fn plain_path_no_encoding() {
            let path = Path::new("/home/user/music/track.aiff");
            assert_eq!(
                path_to_file_uri(path),
                "file://localhost/home/user/music/track.aiff"
            );
        }

        #[test]
        fn space_is_percent_encoded() {
            let path = Path::new("/home/user/music/My Track.aiff");
            assert_eq!(
                path_to_file_uri(path),
                "file://localhost/home/user/music/My%20Track.aiff"
            );
        }

        #[test]
        fn hash_is_percent_encoded() {
            let path = Path::new("/music/track#1.wav");
            assert_eq!(
                path_to_file_uri(path),
                "file://localhost/music/track%231.wav"
            );
        }

        #[test]
        fn question_mark_is_percent_encoded() {
            let path = Path::new("/music/what?.flac");
            assert_eq!(
                path_to_file_uri(path),
                "file://localhost/music/what%3F.flac"
            );
        }

        #[test]
        fn percent_is_double_encoded() {
            let path = Path::new("/music/100%.flac");
            assert_eq!(path_to_file_uri(path), "file://localhost/music/100%25.flac");
        }

        #[test]
        fn ampersand_is_percent_encoded() {
            let path = Path::new("/music/Simon & Garfunkel/track.mp3");
            assert_eq!(
                path_to_file_uri(path),
                "file://localhost/music/Simon%20%26%20Garfunkel/track.mp3"
            );
        }

        #[test]
        fn apostrophe_is_percent_encoded() {
            let path = Path::new("/music/Rock'n'Roll.flac");
            assert_eq!(
                path_to_file_uri(path),
                "file://localhost/music/Rock%27n%27Roll.flac"
            );
        }

        #[test]
        fn square_brackets_are_percent_encoded() {
            let path = Path::new("/music/track[1].wav");
            assert_eq!(
                path_to_file_uri(path),
                "file://localhost/music/track%5B1%5D.wav"
            );
        }
    }
}

// =============================================================================
// xml module — data structures and XML generation
// =============================================================================

pub mod xml {
    /// Beat-grid anchor from a Rekordbox `<TEMPO>` element.
    #[derive(Clone, Debug, Default, PartialEq)]
    pub struct TempoAnchor {
        /// Position of the anchor in seconds (`Inizio`).
        pub inizio_seconds: f64,
        /// The `Bpm` attribute of the TEMPO element, when present and numeric.
        pub bpm: Option<f32>,
        /// Numerator of `Metro` (`"3/4"` gives 3), when present, parsable and not 0.
        pub metro_numerator: Option<std::num::NonZeroU8>,
        /// `Battito`: the 1-based beat within the bar that the anchor sits on.
        /// `None` when missing or unparsable (treated as 1).
        pub battito: Option<u8>,
    }

    impl TempoAnchor {
        /// Beats per bar: the numerator of `Metro`, 4 when missing, unparsable or 0.
        pub fn beats_per_bar(&self) -> u8 {
            self.metro_numerator.map_or(4, std::num::NonZeroU8::get)
        }

        /// The 1-based beat within the bar the anchor sits on (`Battito`); a missing,
        /// unparsable or 0 value counts as 1, the downbeat.
        pub fn beat_in_bar(&self) -> u8 {
            self.battito.filter(|&b| b >= 1).unwrap_or(1)
        }
    }

    /// Why a track's grid evidence is not one constant grid.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum DeviationCause {
        /// The anchor's (or beat's) tempo differs from the first one's (to 2 decimals), or the
        /// fitted tempo does not round to the stated one.
        Bpm,
        /// The anchor's `Metro` differs from the first one's.
        Meter,
        /// No constant-tempo lattice at the stated tempo puts every listed beat on the
        /// millisecond rekordbox has it (ADR-069 §4).
        OffGrid,
        /// The anchor's `Battito` (the beat's bar position) is not the bar position
        /// extrapolated from the first.
        BarPosition,
    }

    /// The first anchor (or beat) that breaks the first one's grid, and how far off the grid is.
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub struct Deviation {
        /// Which anchor breaks the rule: its index among the anchors, or for a stick the
        /// beat's own index in the `PQTZ` (beats with no tempo count, so it is the number
        /// rekordbox's beat list has it at).
        pub anchor: usize,
        pub cause: DeviationCause,
        /// For [`DeviationCause::OffGrid`] only: the worst distance, in ms, of an anchor or beat
        /// from the best constant lattice at any tempo (the error of the fit that came closest,
        /// `NotConstant::worst_ms`, over 0.75). The other causes have none, and neither has an
        /// XML's off-grid anchor that a lattice at another tempo or a finer anchor than the XML
        /// can state would reproduce.
        pub worst_offset_ms: Option<f64>,
    }

    /// A constant grid the evidence reproduces exactly: every listed beat is at the same
    /// millisecond on the lattice (`BeatGrid::beat_ms`).
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub struct ConstantGrid {
        /// The lattice. Beat 0 is the first listed anchor or the stick's first downbeat, so a
        /// `CueOnBeat` index names the same beat as before; beat 1 starts the bar the first
        /// listed beat sits in ([`bar_one_index`], #250), and may lie before 0 ms.
        pub lattice: music_primitives::BeatGrid,
        /// Whether the evidence states sub-millisecond anchors and tempos (a stick lists
        /// every beat) or only the XML's whole ms and hundredths.
        pub exact: bool,
        /// A stick's first beat, when its first downbeat is a later one (ADR-059 §8).
        pub earlier_beat: Option<EarlierBeat>,
    }

    /// What a track's grid evidence says about its grid.
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub enum TempoKind {
        /// No TEMPO, or no tempo to build a grid from.
        Absent,
        /// One lattice reproduces every anchor (or beat) to the millisecond.
        Constant(ConstantGrid),
        /// No single lattice describes the track.
        Variable(Deviation),
    }

    /// One beat of a USB stick's `PQTZ`, as the stick states it: whole ms, a bar position
    /// from 1 to 4 and the tempo in hundredths of a BPM (0 for a beat with no tempo).
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct StickBeat {
        pub time_ms: u32,
        pub bar_position: u8,
        pub tempo_centi: u32,
    }

    /// What a track says about its beat grid (ADR-069): the XML's `<TEMPO>` anchors, or every
    /// beat of a USB stick. Both go through the one exact rule ([`classify`](Self::classify)).
    #[derive(Clone, Debug, PartialEq)]
    pub enum GridEvidence {
        Anchors(TempoSet),
        Beats(Vec<StickBeat>),
    }

    impl Default for GridEvidence {
        /// No anchors.
        fn default() -> Self {
            Self::Anchors(TempoSet::default())
        }
    }

    impl From<TempoSet> for GridEvidence {
        fn from(set: TempoSet) -> Self {
            Self::Anchors(set)
        }
    }

    /// The usable beats of a stick (those with a tempo) from its first downbeat on, or from its
    /// first beat when none is a downbeat: the beats the grid is made of, each with its index in
    /// the `PQTZ` (a beat with no tempo leaves a gap in the indices; the fit handles gaps). What
    /// comes before is the earlier beat.
    fn stick_run(beats: &[StickBeat]) -> (Vec<(usize, &StickBeat)>, Option<EarlierBeat>) {
        let usable: Vec<(usize, &StickBeat)> = beats
            .iter()
            .enumerate()
            .filter(|(_, b)| b.tempo_centi != 0)
            .collect();
        let start = usable
            .iter()
            .position(|(_, b)| b.bar_position == 1)
            .unwrap_or(0);
        let earlier = usable[..start].first().map(|(_, b)| EarlierBeat {
            inizio_seconds: f64::from(b.time_ms) / 1000.0,
            battito: b.bar_position,
        });
        (usable[start..].to_vec(), earlier)
    }

    impl GridEvidence {
        /// The anchors of an XML's TEMPO; none for a stick's beats.
        pub fn anchors(&self) -> &[TempoAnchor] {
            match self {
                Self::Anchors(set) => set.anchors(),
                Self::Beats(_) => &[],
            }
        }

        /// The first anchor of an XML's TEMPO (as given); none for a stick's beats.
        pub fn first(&self) -> Option<&TempoAnchor> {
            self.anchors().first()
        }

        /// Adds an anchor read from an XML `<TEMPO>`. Only the XML parser does, on a track it
        /// has just made: a stick's beats are replaced by the anchor.
        pub fn push(&mut self, anchor: TempoAnchor) {
            match self {
                Self::Anchors(set) => set.push(anchor),
                Self::Beats(_) => *self = Self::Anchors(TempoSet::single(anchor)),
            }
        }

        /// No evidence at all: no anchors, no beats.
        pub fn is_empty(&self) -> bool {
            match self {
                Self::Anchors(set) => set.is_empty(),
                Self::Beats(beats) => beats.is_empty(),
            }
        }

        /// The first anchor, or the first beat of a stick's run as the anchor the first
        /// `Inizio` would be: what an earlier import's truncated grid was made of.
        pub fn first_anchor(&self) -> Option<TempoAnchor> {
            match self {
                Self::Anchors(set) => set.first().cloned(),
                Self::Beats(beats) => {
                    let (run, _) = stick_run(beats);
                    run.first().map(|(_, b)| TempoAnchor {
                        inizio_seconds: f64::from(b.time_ms) / 1000.0,
                        bpm: Some(b.tempo_centi as f32 / 100.0),
                        metro_numerator: std::num::NonZeroU8::new(4),
                        battito: Some(b.bar_position),
                    })
                }
            }
        }

        /// The ms of the beats the grid is made of: a stick's run, or an XML's anchors. What two
        /// copies of a track are compared by (`BeatGrid::reproduces_within`).
        pub fn beat_times_ms(&self) -> Vec<i64> {
            match self {
                Self::Anchors(set) => set.anchors().iter().map(anchor_ms).collect(),
                Self::Beats(beats) => stick_run(beats)
                    .0
                    .iter()
                    .map(|(_, b)| i64::from(b.time_ms))
                    .collect(),
            }
        }

        /// How many beats of a stick have no tempo: they are left out of the grid.
        pub fn beats_without_tempo(&self) -> usize {
            match self {
                Self::Anchors(_) => 0,
                Self::Beats(beats) => beats.iter().filter(|b| b.tempo_centi == 0).count(),
            }
        }

        /// Classify the evidence by the one exact rule (ADR-069 §4): the beats are
        /// [`TempoKind::Constant`] exactly when a constant-tempo lattice puts every one on the
        /// millisecond the evidence has it, at the stated tempo (to 2 decimals) and with bar
        /// positions running on from the first. `average_bpm` is the tempo of an anchor with
        /// no `Bpm`.
        pub fn classify(&self, average_bpm: Option<f32>) -> TempoKind {
            match self {
                Self::Anchors(set) => set.classify(average_bpm),
                Self::Beats(beats) => classify_beats(beats),
            }
        }
    }

    /// The first beat a USB stick listed, when its first downbeat is a later one (the beats
    /// before it are not in the grid). Whole ms, as the stick holds it. Pre-V3 imports rebuilt
    /// the downbeat from it (`LegacyStickRebuild`, ADR-059 §8).
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub struct EarlierBeat {
        /// Where it is, in seconds.
        pub inizio_seconds: f64,
        /// Its place in its bar, from 1.
        pub battito: u8,
    }

    /// Rekordbox's bar 1 (ADR-059 §1, #250): the bar its first listed beat or anchor sits in.
    /// The lattice index of beat 1, from that beat's index (`first_listed_index`, from beat 0)
    /// and its place in the bar (`bar_position`, `Battito`, from 1):
    /// `first_listed_index - (bar_position - 1)`. It may lie before 0 ms; beat 0 is not moved,
    /// so no `CueOnBeat` index changes. A place past the bar's `beats_per_bar` wraps into it.
    /// The one rule of the stick and the XML readers alike.
    pub fn bar_one_index(
        first_listed_index: i64,
        bar_position: u8,
        beats_per_bar: std::num::NonZeroU8,
    ) -> i32 {
        let place = (i64::from(bar_position) - 1).rem_euclid(i64::from(beats_per_bar.get()));
        let index = first_listed_index - place;
        i32::try_from(index).unwrap_or(if index < 0 { i32::MIN } else { i32::MAX })
    }

    /// An anchor's `Inizio`, in whole ms.
    fn anchor_ms(anchor: &TempoAnchor) -> i64 {
        (anchor.inizio_seconds * 1000.0).round() as i64
    }

    /// A stick's grid by the one rule (the XML's anchors have their own bar checks, in
    /// [`TempoSet::classify`]): the same stated tempo on every beat, bar positions running on
    /// from the first, and one constant lattice (`fit_beats_stated`) with every beat within the
    /// tolerance. The stated tempo is the label and a preference: the beats decide the grid's.
    fn classify_beats(beats: &[StickBeat]) -> TempoKind {
        let (run, earlier_beat) = stick_run(beats);
        let Some(&(first_index, first)) = run.first() else {
            return TempoKind::Absent;
        };
        let centi = first.tempo_centi;
        let variable = |anchor: usize, cause, worst_offset_ms| {
            TempoKind::Variable(Deviation {
                anchor,
                cause,
                worst_offset_ms,
            })
        };
        if let Some(&(i, _)) = run.iter().find(|(_, b)| b.tempo_centi != centi) {
            return variable(i, DeviationCause::Bpm, None);
        }
        // A stated tempo outside the tempos MDMA holds is not one it can build a grid from.
        let Ok(stated) = music_primitives::Bpm::try_from(centi) else {
            return variable(first_index, DeviationCause::Bpm, None);
        };
        let position =
            |i: usize| ((usize::from(first.bar_position) - 1 + (i - first_index)) % 4 + 1) as u8;
        if let Some(&(i, _)) = run.iter().find(|(i, b)| b.bar_position != position(*i)) {
            return variable(i, DeviationCause::BarPosition, None);
        }
        // Bar 1 is the bar of the first beat the stick lists (#250), which may precede the
        // run: its index counts back from the run's first beat, gaps included. The bars are the
        // run's (from its first beat's place), so a listed beat whose own place disagrees with
        // them still has a bar of the run; it does not make the grid variable.
        let listed_index = beats
            .iter()
            .position(|b| b.tempo_centi != 0)
            .unwrap_or(first_index);
        let four = std::num::NonZeroU8::new(4).unwrap_or(std::num::NonZeroU8::MIN);
        let run_bar = i64::from(bar_one_index(0, first.bar_position, four));
        let listed = listed_index as i64 - first_index as i64;
        let bar_one =
            i32::try_from(run_bar + (listed - run_bar).div_euclid(4) * 4).unwrap_or(i32::MIN);
        // Beat numbers are the PQTZ's, from the first of the run: a beat with no tempo is a gap.
        let samples: Vec<(i64, i64)> = run
            .iter()
            .map(|&(i, b)| ((i - first_index) as i64, i64::from(b.time_ms)))
            .collect();
        match music_primitives::fit_beats_stated(&samples, stated) {
            Ok(fit) => TempoKind::Constant(ConstantGrid {
                lattice: fit.into_grid(four).with_beat_one(bar_one),
                exact: true,
                earlier_beat,
            }),
            Err(not_constant) => variable(
                first_index + usize::try_from(not_constant.worst_index).unwrap_or(0),
                DeviationCause::OffGrid,
                not_constant.worst_ms(),
            ),
        }
    }

    /// All `<TEMPO>` anchors of a track, in file order. Empty means no TEMPO (on
    /// export: rekordbox analyses the track itself).
    #[derive(Clone, Debug, Default, PartialEq)]
    pub struct TempoSet {
        anchors: Vec<TempoAnchor>,
    }

    impl TempoSet {
        pub fn new(anchors: Vec<TempoAnchor>) -> Self {
            Self { anchors }
        }

        pub fn single(anchor: TempoAnchor) -> Self {
            Self::new(vec![anchor])
        }

        pub fn push(&mut self, anchor: TempoAnchor) {
            self.anchors.push(anchor);
        }

        pub fn anchors(&self) -> &[TempoAnchor] {
            &self.anchors
        }

        pub fn first(&self) -> Option<&TempoAnchor> {
            self.anchors.first()
        }

        pub fn is_empty(&self) -> bool {
            self.anchors.is_empty()
        }

        pub fn is_single(&self) -> bool {
            self.anchors.len() == 1
        }

        /// Classify the set by the one exact rule (ADR-069 §4; the anchors' `Inizio` in whole ms).
        /// The set is [`TempoKind::Constant`] when every later anchor has the first anchor's
        /// `Bpm` (to 2 decimals; a missing `Bpm` reads as `average_bpm`) and `Metro`, has the
        /// `Battito` that the bar position extrapolated from the first anchor gives, and the
        /// legacy grid has every anchor on its very millisecond: the stated tempo (hundredths)
        /// and a whole-ms anchor, which is exactly the grid that is written (an XML's anchors
        /// are not exact evidence, so no finer lattice is invented for them). Without a tempo
        /// there is no grid to compare against (nor to import): `Absent`.
        pub fn classify(&self, average_bpm: Option<f32>) -> TempoKind {
            let Some(first) = self.first() else {
                return TempoKind::Absent;
            };
            let hundredths = |a: &TempoAnchor| {
                a.bpm
                    .or(average_bpm)
                    .map(|b| (f64::from(b) * 100.0).round() as i64)
            };
            let Some((centi, stated)) = hundredths(first)
                .and_then(|h| u32::try_from(h).ok())
                .and_then(|c| Some((c, music_primitives::Bpm::try_from(c).ok()?)))
            else {
                return TempoKind::Absent;
            };
            let bar = first.beats_per_bar();
            let first_position = i64::from(first.beat_in_bar()) - 1;
            // Each anchor's beat number: the nearest beat of the stated tempo from the first.
            let beat_ms = 6_000_000.0 / f64::from(centi);
            let first_ms = anchor_ms(first);
            let samples: Vec<(i64, i64)> = self
                .anchors
                .iter()
                .map(|a| {
                    let ms = anchor_ms(a);
                    (((ms - first_ms) as f64 / beat_ms).round() as i64, ms)
                })
                .collect();
            let variable = |anchor, cause, worst_offset_ms| {
                TempoKind::Variable(Deviation {
                    anchor,
                    cause,
                    worst_offset_ms,
                })
            };
            // The fit of the anchors so far: one anchor is always a lattice at the stated tempo.
            // (what an XML can state and what its grid is written as: the stated hundredths and
            // a whole-ms anchor, `music_primitives::fit_legacy`)
            let mut fit = match music_primitives::fit_legacy(&samples[..1], stated) {
                Ok(fit) => fit,
                Err(not_constant) => {
                    return variable(0, DeviationCause::OffGrid, not_constant.worst_ms())
                }
            };
            for (index, anchor) in self.anchors.iter().enumerate().skip(1) {
                let expected_beat =
                    (first_position + samples[index].0).rem_euclid(i64::from(bar)) + 1;
                if hundredths(anchor) != Some(i64::from(centi)) {
                    return variable(index, DeviationCause::Bpm, None);
                } else if anchor.beats_per_bar() != bar {
                    return variable(index, DeviationCause::Meter, None);
                }
                match music_primitives::fit_legacy(&samples[..=index], stated) {
                    Ok(next) => fit = next,
                    Err(not_constant) => {
                        return variable(index, DeviationCause::OffGrid, not_constant.worst_ms())
                    }
                }
                if i64::from(anchor.beat_in_bar()) != expected_beat {
                    return variable(index, DeviationCause::BarPosition, None);
                }
            }
            let beats_per_bar = std::num::NonZeroU8::new(bar).unwrap_or(std::num::NonZeroU8::MIN);
            TempoKind::Constant(ConstantGrid {
                lattice: fit.into_grid(beats_per_bar).with_beat_one(bar_one_index(
                    0,
                    first.beat_in_bar(),
                    beats_per_bar,
                )),
                exact: false,
                earlier_beat: None,
            })
        }
    }

    /// A cue point or loop marker from a Rekordbox `<POSITION_MARK>` element.
    ///
    /// Unknown attributes (e.g. `Red`, `Green`, `Blue` from Rekordbox 6
    /// colour metadata) are silently ignored during parsing.
    #[derive(Clone, Debug, PartialEq)]
    pub struct PositionMark {
        /// Display name (may be empty for unnamed cue points).
        pub name: String,
        /// Rekordbox mark type: `0` = cue / memory cue, `4` = loop.
        pub mark_type: i32,
        /// Cue start position in seconds.
        pub start_seconds: f64,
        /// Loop end position in seconds (loops only; `None` for non-loop marks).
        pub end_seconds: Option<f64>,
        /// Hot-cue slot: `-1` = memory cue, `0..=7` = hot cue.
        pub num: i32,
    }

    /// The distance between two ratings rekordbox writes: 0, 51, 102, 153, 204, 255 for 0 to
    /// 5 stars. [`RekordboxTrack::rating`] is `stars × RATING_PER_STAR`.
    pub const RATING_PER_STAR: u32 = 51;

    /// A single track entry for the Rekordbox XML collection.
    ///
    /// This is the source-neutral rekordbox model: the XML parser and the USB stick reader
    /// (`pioneer_import`) both produce it, so the import applies either.
    #[derive(Clone, Debug, Default, PartialEq)]
    pub struct RekordboxTrack {
        pub track_id: u32,
        pub name: String,
        pub artist: String,
        pub album: String,
        pub genre: String,
        pub kind: String,
        pub size: u64,
        pub total_time: u32,
        pub average_bpm: Option<f32>,
        pub tonality: Option<String>,
        pub track_number: Option<u32>,
        pub disc_number: Option<u32>,
        pub year: Option<String>,
        pub label: Option<String>,
        pub comment: Option<String>,
        pub date_added: Option<String>, // "YYYY-MM-DD"
        pub bitrate: Option<u32>,
        pub sample_rate: Option<u32>,
        pub location: String, // file://localhost/ URI
        /// The album artist. The USB stick holds it; the XML leaves it `None`.
        pub album_artist: Option<String>,
        /// The composer. The USB stick holds it; the XML leaves it `None`.
        pub composer: Option<String>,
        /// The remixer. The USB stick holds it; the XML leaves it `None`.
        pub remixer: Option<String>,
        /// The original artist. The USB stick holds it; the XML leaves it `None`.
        pub original_artist: Option<String>,
        /// The mix name. The USB stick holds it; the XML leaves it `None`.
        pub mix_name: Option<String>,
        /// The ISRC. The USB stick holds it; the XML leaves it `None`.
        pub isrc: Option<String>,
        /// The colour label's name from the colour table (e.g. `Pink`). Stick only.
        pub colour: Option<String>,
        /// The lyricist. Stick only.
        pub lyricist: Option<String>,
        /// The release date as the stick holds it. Stick only.
        pub release_date: Option<String>,
        /// The track's message. Stick only.
        pub message: Option<String>,
        /// The play count, when above 0. Stick only.
        pub play_count: Option<u32>,
        /// The `Rating` attribute: 0, 51, 102, 153, 204 or 255 (0 to 5 stars). 0 when absent.
        pub rating: u32,
        /// What the track says about its beat grid: the `<TEMPO>` anchors (empty writes no
        /// `<TEMPO>`), or every beat of a USB stick (ADR-069).
        pub tempo: GridEvidence,
        /// Cue points and loops, as rekordbox states them or not read. No marks produce no
        /// `<POSITION_MARK>` output.
        pub cues: Cues,
        /// The My Tags, in rekordbox's order. Stick only (`exportExt.pdb`); the XML has none.
        pub my_tags: Vec<MyTag>,
    }

    /// What a copy of a track says about rekordbox's cues. Not being able to read them is not
    /// rekordbox saying there are none: an import restating rekordbox's cues leaves a copy that
    /// is `Unread` out of the restating.
    #[derive(Clone, Debug, PartialEq)]
    pub enum Cues {
        /// The cues and loops rekordbox states (maybe none).
        Stated(Vec<PositionMark>),
        /// The cues could not be read (a stick track whose analysis file is missing or
        /// unreadable): it says nothing, not even that there are none.
        Unread,
    }

    impl Default for Cues {
        /// No cues stated.
        fn default() -> Self {
            Self::Stated(Vec::new())
        }
    }

    impl Cues {
        /// The marks listed: none for cues that were not read.
        pub fn marks(&self) -> &[PositionMark] {
            match self {
                Self::Stated(marks) => marks,
                Self::Unread => &[],
            }
        }

        /// The marks rekordbox states, to change; none for cues that were not read (they stay
        /// unread: a mark can not be added to what was not read).
        pub fn stated_mut(&mut self) -> Option<&mut Vec<PositionMark>> {
            match self {
                Self::Stated(marks) => Some(marks),
                Self::Unread => None,
            }
        }

        /// Does this say what rekordbox's cues are, even when there are none?
        pub fn is_stated(&self) -> bool {
            matches!(self, Self::Stated(_))
        }
    }

    /// A rekordbox My Tag: a tag `name` in a `category`, such as "Genre" / "Techno".
    #[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
    pub struct MyTag {
        /// The category's name.
        pub category: String,
        /// The tag's name, within its category.
        pub name: String,
    }

    /// A playlist entry referencing tracks by ID.
    ///
    /// Part of the source-neutral rekordbox model, like [`RekordboxTrack`]: produced by the
    /// XML parser and by the USB stick reader (`pioneer_import`).
    #[derive(Clone, Debug, PartialEq)]
    pub struct RekordboxPlaylist {
        pub name: String,
        /// The names of the folders from the top down to this playlist, the playlist's own
        /// name last (never empty). Names are not unique across folders; the path is what
        /// tells two playlists of one name apart. The XML's `ROOT` node is not part of it.
        pub path: Vec<String>,
        pub track_ids: Vec<u32>,
    }

    /// A node of a playlist tree, as the XML `<NODE>` elements and the stick's playlist tree
    /// both give it: a playlist with tracks, or a folder with children.
    /// [`flatten_playlists`] makes the playlists of a tree.
    #[derive(Clone, Debug, PartialEq)]
    pub enum PlaylistNode {
        /// A playlist: its name, its tracks in order, and whatever is nested inside it
        /// (a normal tree has nothing).
        Playlist {
            name: String,
            track_ids: Vec<u32>,
            children: Vec<PlaylistNode>,
        },
        /// A folder, or the unnamed root. Folders are not playlists, but their names are the
        /// path of the playlists inside them. An empty name is no part of a path.
        Folder {
            name: String,
            children: Vec<PlaylistNode>,
        },
    }

    impl PlaylistNode {
        pub fn playlist(name: String, track_ids: Vec<u32>) -> Self {
            Self::Playlist {
                name,
                track_ids,
                children: Vec::new(),
            }
        }

        /// A folder with no name (the root): it adds nothing to a path.
        pub fn folder(children: Vec<PlaylistNode>) -> Self {
            Self::named_folder(String::new(), children)
        }

        pub fn named_folder(name: String, children: Vec<PlaylistNode>) -> Self {
            Self::Folder { name, children }
        }

        pub(super) fn children_mut(&mut self) -> &mut Vec<PlaylistNode> {
            match self {
                Self::Playlist { children, .. } | Self::Folder { children, .. } => children,
            }
        }

        /// This node as a folder of its own children: what an open node becomes when the file
        /// ends before it closes (it is not a playlist, but what closed inside it is).
        pub(super) fn into_folder(self) -> Self {
            match self {
                Self::Folder { .. } => self,
                Self::Playlist { children, .. } => Self::folder(children),
            }
        }
    }

    /// The playlists of a tree, flattened: a folder is not a playlist, and a playlist with no
    /// name is dropped. A node's children come before the node itself, which for the leaves of
    /// a normal tree is document order. Each playlist's `path` is the names of the nodes
    /// above it, the unnamed ones left out, then its own name.
    pub fn flatten_playlists(roots: Vec<PlaylistNode>) -> Vec<RekordboxPlaylist> {
        fn walk(node: PlaylistNode, above: &mut Vec<String>, out: &mut Vec<RekordboxPlaylist>) {
            match node {
                PlaylistNode::Folder { name, children } => {
                    let named = !name.is_empty();
                    if named {
                        above.push(name);
                    }
                    for child in children {
                        walk(child, above, out);
                    }
                    if named {
                        above.pop();
                    }
                }
                PlaylistNode::Playlist {
                    name,
                    track_ids,
                    children,
                } => {
                    let named = !name.is_empty();
                    if named {
                        above.push(name.clone());
                    }
                    for child in children {
                        walk(child, above, out);
                    }
                    if named {
                        out.push(RekordboxPlaylist {
                            name,
                            path: above.clone(),
                            track_ids,
                        });
                        above.pop();
                    }
                }
            }
        }
        let mut out = Vec::new();
        for root in roots {
            walk(root, &mut Vec::new(), &mut out);
        }
        out
    }

    #[cfg(test)]
    mod flatten_tests {
        use super::*;

        #[test]
        fn leaves_are_named_and_folders_and_nameless_playlists_dropped() {
            let tree = vec![
                PlaylistNode::folder(vec![
                    PlaylistNode::playlist("A".into(), vec![1]),
                    PlaylistNode::folder(vec![PlaylistNode::playlist("B".into(), vec![2, 3])]),
                    PlaylistNode::playlist(String::new(), vec![9]),
                ]),
                PlaylistNode::playlist("C".into(), vec![]),
            ];
            let lists: Vec<_> = flatten_playlists(tree)
                .into_iter()
                .map(|p| (p.name, p.track_ids))
                .collect();
            assert_eq!(
                lists,
                [
                    ("A".to_owned(), vec![1]),
                    ("B".to_owned(), vec![2, 3]),
                    ("C".to_owned(), vec![])
                ]
            );
        }

        #[test]
        fn a_playlist_path_is_the_named_folders_above_it_then_its_own_name() {
            let tree = vec![PlaylistNode::folder(vec![
                PlaylistNode::named_folder(
                    "Sets".into(),
                    vec![
                        PlaylistNode::named_folder(
                            "2026".into(),
                            vec![PlaylistNode::playlist("Warm".into(), vec![1])],
                        ),
                        PlaylistNode::playlist("Warm".into(), vec![2]),
                    ],
                ),
                PlaylistNode::playlist("Warm".into(), vec![3]),
            ])];
            let paths: Vec<Vec<String>> = flatten_playlists(tree)
                .into_iter()
                .map(|p| p.path)
                .collect();
            let path =
                |parts: &[&str]| -> Vec<String> { parts.iter().map(|s| s.to_string()).collect() };
            assert_eq!(
                paths,
                [
                    path(&["Sets", "2026", "Warm"]),
                    path(&["Sets", "Warm"]),
                    path(&["Warm"])
                ]
            );
        }
    }

    /// A full Rekordbox library with tracks and playlists.
    #[derive(Clone)]
    pub struct RekordboxLibrary {
        pub tracks: Vec<RekordboxTrack>,
        pub playlists: Vec<RekordboxPlaylist>,
    }

    /// XML-escape a string for use in attribute values and text content.
    fn xml_escape(s: &str) -> String {
        let mut out = String::with_capacity(s.len());
        for ch in s.chars() {
            match ch {
                '&' => out.push_str("&amp;"),
                '<' => out.push_str("&lt;"),
                '>' => out.push_str("&gt;"),
                '"' => out.push_str("&quot;"),
                c => out.push(c),
            }
        }
        out
    }

    impl RekordboxLibrary {
        /// Generate a Rekordbox-compatible XML string.
        pub fn to_xml(&self) -> String {
            let mut out = String::new();

            out.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
            out.push_str("<DJ_PLAYLISTS Version=\"1.0.0\">\n");
            out.push_str(
                "  <PRODUCT Name=\"rekordbox\" Version=\"6.0.0\" Company=\"AlphaTheta\"/>\n",
            );

            // COLLECTION
            let entry_count = self.tracks.len();
            out.push_str(&format!("  <COLLECTION Entries=\"{}\">\n", entry_count));

            for track in &self.tracks {
                write_track(&mut out, track);
            }

            out.push_str("  </COLLECTION>\n");

            // PLAYLISTS
            out.push_str("  <PLAYLISTS>\n");

            if self.playlists.is_empty() {
                out.push_str("    <NODE Type=\"0\" Name=\"ROOT\" Count=\"0\"/>\n");
            } else {
                let playlist_count = self.playlists.len();
                out.push_str(&format!(
                    "    <NODE Type=\"0\" Name=\"ROOT\" Count=\"{}\">\n",
                    playlist_count
                ));
                out.push_str(&format!(
                    "      <NODE Name=\"MDMA Export\" Type=\"0\" Count=\"{}\">\n",
                    playlist_count
                ));

                for playlist in &self.playlists {
                    out.push_str(&format!(
                        "        <NODE Name=\"{}\" Type=\"1\" KeyType=\"0\" Entries=\"{}\">\n",
                        xml_escape(&playlist.name),
                        playlist.track_ids.len()
                    ));
                    for &id in &playlist.track_ids {
                        out.push_str(&format!("          <TRACK Key=\"{}\"/>\n", id));
                    }
                    out.push_str("        </NODE>\n");
                }

                out.push_str("      </NODE>\n");
                out.push_str("    </NODE>\n");
            }

            out.push_str("  </PLAYLISTS>\n");
            out.push_str("</DJ_PLAYLISTS>\n");

            out
        }
    }

    fn write_track(out: &mut String, track: &RekordboxTrack) {
        out.push_str("    <TRACK");
        out.push_str(&format!(" TrackID=\"{}\"", track.track_id));
        out.push_str(&format!(" Name=\"{}\"", xml_escape(&track.name)));
        out.push_str(&format!(" Artist=\"{}\"", xml_escape(&track.artist)));
        out.push_str(&format!(" Album=\"{}\"", xml_escape(&track.album)));
        out.push_str(&format!(" Genre=\"{}\"", xml_escape(&track.genre)));
        out.push_str(&format!(" Kind=\"{}\"", xml_escape(&track.kind)));
        out.push_str(&format!(" Size=\"{}\"", track.size));
        out.push_str(&format!(" TotalTime=\"{}\"", track.total_time));

        if let Some(bpm) = track.average_bpm {
            out.push_str(&format!(" AverageBpm=\"{:.2}\"", bpm));
        }

        out.push_str(&format!(
            " TrackNumber=\"{}\"",
            track.track_number.unwrap_or(0)
        ));
        out.push_str(&format!(
            " DiscNumber=\"{}\"",
            track.disc_number.unwrap_or(0)
        ));
        out.push_str(&format!(
            " Year=\"{}\"",
            xml_escape(track.year.as_deref().unwrap_or(""))
        ));
        out.push_str(&format!(
            " Label=\"{}\"",
            xml_escape(track.label.as_deref().unwrap_or(""))
        ));
        out.push_str(&format!(
            " Comments=\"{}\"",
            xml_escape(track.comment.as_deref().unwrap_or(""))
        ));
        out.push_str(&format!(" Rating=\"{}\"", track.rating));
        out.push_str(" Colour=\"0\"");
        out.push_str(&format!(
            " DateAdded=\"{}\"",
            xml_escape(track.date_added.as_deref().unwrap_or(""))
        ));
        out.push_str(&format!(" BitRate=\"{}\"", track.bitrate.unwrap_or(0)));
        out.push_str(&format!(
            " SampleRate=\"{}\"",
            track.sample_rate.unwrap_or(0)
        ));

        if let Some(ref tonality) = track.tonality {
            out.push_str(&format!(" Tonality=\"{}\"", xml_escape(tonality)));
        }

        out.push_str(&format!(" Location=\"{}\"", xml_escape(&track.location)));

        // Every anchor is written, so a set is never collapsed. An anchor's Bpm,
        // else the track's AverageBpm, is its tempo; with neither it is skipped.
        // An empty set writes no TEMPO: this writer never invents a placeholder.
        let tempo: Vec<(&TempoAnchor, f32)> = track
            .tempo
            .anchors()
            .iter()
            .filter_map(|a| Some((a, a.bpm.or(track.average_bpm)?)))
            .collect();
        let has_children = !tempo.is_empty() || !track.cues.marks().is_empty();
        if has_children {
            out.push_str(">\n");
            for (a, bpm) in tempo {
                out.push_str(&format!(
                    "      <TEMPO Inizio=\"{:.3}\" Bpm=\"{:.2}\" Metro=\"{}/4\" Battito=\"{}\"/>\n",
                    a.inizio_seconds,
                    bpm,
                    a.beats_per_bar(),
                    a.beat_in_bar()
                ));
            }
            for mark in track.cues.marks() {
                write_position_mark(out, mark);
            }
            out.push_str("    </TRACK>\n");
        } else {
            out.push_str("/>\n");
        }
    }

    fn write_position_mark(out: &mut String, mark: &PositionMark) {
        out.push_str("      <POSITION_MARK");
        out.push_str(&format!(" Name=\"{}\"", xml_escape(&mark.name)));
        out.push_str(&format!(" Type=\"{}\"", mark.mark_type));
        out.push_str(&format!(" Start=\"{:.3}\"", mark.start_seconds));
        if let Some(end) = mark.end_seconds {
            out.push_str(&format!(" End=\"{:.3}\"", end));
        }
        out.push_str(&format!(" Num=\"{}\"", mark.num));
        out.push_str("/>\n");
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        fn make_test_library() -> RekordboxLibrary {
            RekordboxLibrary {
                tracks: vec![RekordboxTrack {
                    track_id: 1,
                    name: "Test Track".to_string(),
                    artist: "Test Artist".to_string(),
                    album: "Test Album".to_string(),
                    genre: "Techno".to_string(),
                    kind: "AIFF File".to_string(),
                    size: 12345678,
                    total_time: 423,
                    average_bpm: Some(128.0),
                    tonality: Some("8B".to_string()),
                    track_number: Some(1),
                    disc_number: Some(1),
                    year: Some("2023".to_string()),
                    label: Some("Fabric".to_string()),
                    comment: None,
                    date_added: Some("2024-06-15".to_string()),
                    bitrate: Some(1411),
                    sample_rate: Some(44100),
                    location: "file://localhost/music/Test%20Track.aiff".to_string(),
                    tempo: GridEvidence::default(),
                    rating: 0,
                    cues: Default::default(),
                    ..Default::default()
                }],
                playlists: vec![RekordboxPlaylist {
                    name: "My Set".to_string(),
                    path: vec!["My Set".to_string()],
                    track_ids: vec![1],
                }],
            }
        }

        #[test]
        fn xml_has_dj_playlists_root() {
            let xml = make_test_library().to_xml();
            assert!(
                xml.contains("<DJ_PLAYLISTS Version=\"1.0.0\">"),
                "missing root"
            );
            assert!(xml.contains("</DJ_PLAYLISTS>"), "missing closing root");
        }

        #[test]
        fn xml_collection_entry_count_matches_tracks() {
            let xml = make_test_library().to_xml();
            assert!(
                xml.contains("COLLECTION Entries=\"1\""),
                "COLLECTION Entries should be 1"
            );
        }

        #[test]
        fn xml_track_attributes_present() {
            let xml = make_test_library().to_xml();
            assert!(xml.contains("TrackID=\"1\""), "TrackID missing");
            assert!(xml.contains("Name=\"Test Track\""), "Name missing");
            assert!(xml.contains("Artist=\"Test Artist\""), "Artist missing");
            assert!(xml.contains("AverageBpm=\"128.00\""), "BPM missing");
            assert!(xml.contains("Tonality=\"8B\""), "Tonality missing");
            assert!(xml.contains("Kind=\"AIFF File\""), "Kind missing");
            assert!(xml.contains("Size=\"12345678\""), "Size missing");
            assert!(xml.contains("TotalTime=\"423\""), "TotalTime missing");
            assert!(xml.contains("BitRate=\"1411\""), "BitRate missing");
            assert!(xml.contains("SampleRate=\"44100\""), "SampleRate missing");
            assert!(
                xml.contains("DateAdded=\"2024-06-15\""),
                "DateAdded missing"
            );
        }

        #[test]
        fn xml_tempo_element_present_when_anchor_set() {
            let mut lib = make_test_library();
            lib.tracks[0].tempo = TempoSet::single(TempoAnchor {
                inizio_seconds: 0.018,
                bpm: Some(127.5),
                metro_numerator: std::num::NonZeroU8::new(3),
                battito: Some(1),
            })
            .into();
            let xml = lib.to_xml();
            assert!(
                xml.contains(
                    "<TEMPO Inizio=\"0.018\" Bpm=\"127.50\" Metro=\"3/4\" Battito=\"1\"/>"
                ),
                "TEMPO element missing: {xml}"
            );
        }

        // ── TempoSet: classification ─────────────────────────────────────────────

        fn at(inizio: f64, bpm: f32, metro: u8, battito: u8) -> TempoAnchor {
            TempoAnchor {
                inizio_seconds: inizio,
                bpm: Some(bpm),
                metro_numerator: std::num::NonZeroU8::new(metro),
                battito: Some(battito),
            }
        }

        /// 120 BPM in 4/4: a beat is 500 ms, a bar 2 s.
        fn two(second: TempoAnchor) -> TempoSet {
            TempoSet::new(vec![at(0.0, 120.0, 4, 1), second])
        }

        /// The constant grid a set has, or a panic.
        fn constant(set: &TempoSet, average_bpm: Option<f32>) -> ConstantGrid {
            match set.classify(average_bpm) {
                TempoKind::Constant(grid) => grid,
                other => panic!("constant expected, got {other:?}"),
            }
        }

        fn is_constant(set: &TempoSet) -> bool {
            matches!(set.classify(None), TempoKind::Constant(_))
        }

        #[test]
        fn a_single_anchor_at_zero_on_beat_one_is_a_real_grid() {
            // Rekordbox is the source of truth for grids: 0.000, beat 1, 4/4 is a
            // grid like any other (it used to be skipped as an old-export placeholder).
            let set = TempoSet::single(at(0.0, 128.0, 4, 1));
            let grid = constant(&set, None);
            assert_eq!(grid.lattice.first_beat_ms(), 0);
            assert_eq!(grid.lattice.nano_bpm().get(), 128_000_000_000);
            // Missing Metro and Battito, and Battito 0, read as 4/4 and beat 1.
            assert!(is_constant(&TempoSet::single(at(0.0, 128.0, 4, 0))));
        }

        #[test]
        fn a_real_single_anchor_is_constant_at_the_anchors_ms_and_the_stated_tempo() {
            let set = TempoSet::single(at(0.018, 128.0, 4, 1));
            assert!(set.is_single());
            let grid = constant(&set, None);
            assert_eq!(grid.lattice.first_beat_ns(), 18_000_000);
            assert_eq!(grid.lattice.bpm().as_hundredths(), 12_800);
            assert!(!grid.exact, "an XML states whole ms and hundredths only");
            // On a later beat of the bar: beat 1 starts the bar the anchor is in (#250, rule A).
            assert_eq!(
                constant(&TempoSet::single(at(1.0, 128.0, 4, 3)), None)
                    .lattice
                    .beat_one(),
                -2
            );
        }

        /// #250, rule A: rekordbox's bar 1 is the bar its first beat sits in, so beat 1 is
        /// `first_listed_index - (bar_position - 1)`, and beat 0 stays the first listed beat.
        #[test]
        fn bar_one_is_the_bar_of_the_first_listed_beat() {
            let bar = |n| std::num::NonZeroU8::new(n).unwrap();
            assert_eq!(bar_one_index(0, 1, bar(4)), 0);
            assert_eq!(bar_one_index(0, 2, bar(4)), -1);
            assert_eq!(bar_one_index(0, 4, bar(4)), -3);
            assert_eq!(bar_one_index(-3, 2, bar(4)), -4);
            assert_eq!(bar_one_index(-1, 4, bar(4)), -4);
            // A place past the bar wraps into it: Battito 4 in 3/4 is its beat 1.
            assert_eq!(bar_one_index(0, 4, bar(3)), 0);
            assert_eq!(bar_one_index(0, 2, bar(3)), -1);
        }

        /// Gloria (Ludwig 1696): rekordbox's first beat at 461 ms on Battito 2, 130 BPM. Bar 1
        /// starts about 0 ms, not on the first downbeat at 1846 ms; beat 0 is still 461 ms.
        #[test]
        fn a_first_anchor_on_battito_two_puts_beat_one_a_beat_before_it() {
            let grid = constant(&TempoSet::single(at(0.461, 130.0, 4, 2)), None);
            assert_eq!(grid.lattice.first_beat_ms(), 461);
            assert_eq!(grid.lattice.beat_one(), -1);
            assert!(grid.lattice.beat_one_ms().abs() <= 1, "{grid:?}");
            let phrases = grid
                .lattice
                .phrases(400_000, music_primitives::BarsPerPhrase::DEFAULT);
            assert!(phrases[0] <= 1, "{phrases:?}");
        }

        /// Gloria as a stick lists it: the run starts on the first downbeat (1846 ms), the beats
        /// before it on bar positions 2 to 4. Bar 1 is the bar of the first listed beat.
        #[test]
        fn a_stick_whose_first_beat_is_on_battito_two_has_bar_one_before_it() {
            let beat_ms = 60_000.0 / 130.0;
            let beats: Vec<StickBeat> = (0..400u32)
                .map(|n| StickBeat {
                    time_ms: (461.0 + f64::from(n) * beat_ms).round() as u32,
                    bar_position: ((n + 1) % 4 + 1) as u8,
                    tempo_centi: 13_000,
                })
                .collect();
            let TempoKind::Constant(grid) = GridEvidence::Beats(beats).classify(None) else {
                panic!("constant expected");
            };
            // Beat 0 is the first downbeat, as before: no CueOnBeat index moves.
            assert_eq!(grid.lattice.first_beat_ms(), 1_846);
            assert_eq!(grid.lattice.beat_one(), -4);
            assert!(grid.lattice.beat_one_ms().abs() <= 1, "{grid:?}");
            let phrases = grid
                .lattice
                .phrases(180_000, music_primitives::BarsPerPhrase::DEFAULT);
            assert!(phrases[0] <= 1, "{phrases:?}");
        }

        /// A stick whose beats before the first downbeat state places that do not run on into it
        /// stays the constant grid it is (it used to be): bar 1 is the run's bar holding the first
        /// listed beat, whatever place that beat states.
        #[test]
        fn a_first_beat_on_an_inconsistent_place_keeps_the_grid_constant() {
            // 120 BPM; the downbeat at 1 500 ms is the 4th beat, so the first should be on 2.
            let mut beats: Vec<StickBeat> = (0..16u32)
                .map(|n| StickBeat {
                    time_ms: n * 500,
                    bar_position: ((n + 1) % 4 + 1) as u8,
                    tempo_centi: 12_000,
                })
                .collect();
            beats[0].bar_position = 4;
            let TempoKind::Constant(grid) = GridEvidence::Beats(beats).classify(None) else {
                panic!("constant expected");
            };
            assert_eq!(
                (grid.lattice.first_beat_ms(), grid.lattice.beat_one()),
                (1_500, -4)
            );
        }

        /// A stick whose first listed beat is a downbeat keeps beat 1 on it.
        #[test]
        fn a_stick_that_starts_on_a_downbeat_has_bar_one_there() {
            let beats: Vec<StickBeat> = (0..16u32)
                .map(|n| StickBeat {
                    time_ms: 100 + n * 500,
                    bar_position: (n % 4 + 1) as u8,
                    tempo_centi: 12_000,
                })
                .collect();
            let TempoKind::Constant(grid) = GridEvidence::Beats(beats).classify(None) else {
                panic!("constant expected");
            };
            assert_eq!(
                (grid.lattice.first_beat_ms(), grid.lattice.beat_one()),
                (100, 0)
            );
        }

        #[test]
        fn several_anchors_are_constant_when_one_lattice_reproduces_every_ms() {
            let set = two(at(30.0, 120.0, 4, 1));
            let grid = constant(&set, None);
            assert_eq!(grid.lattice.beat_ms(0), 0);
            assert_eq!(grid.lattice.beat_ms(60), 30_000);
        }

        /// Rekordbox's real tempo is not its stated one: the anchors it carries (Inizio in ms)
        /// land on a lattice at the exact tempo, which is not the stated hundredth. The XML can
        /// only state the hundredth, and its grid is written as that, so such a set is variable;
        /// the stick, which lists every beat, is where the real tempo is read (ADR-069).
        #[test]
        fn anchors_that_carry_a_drift_are_variable_for_an_xml() {
            // Understanding: 81.2166 BPM really, stated as 81.22, first beat at 520 ms. Anchors
            // 100 and 200 beats on, in whole ms as the XML has them.
            let real = music_primitives::BeatGrid::from_fine(
                520_000_000,
                music_primitives::NanoBpm::new(81_216_600_000).unwrap(),
                std::num::NonZeroU8::new(4).unwrap(),
            );
            let anchor = |n| at(real.beat_ms(n) as f64 / 1000.0, 81.22, 4, 1);
            let set = TempoSet::new(vec![anchor(0), anchor(100), anchor(200)]);
            // The stated 81.22 lattice does not have them on their ms (6 ms by beat 200)...
            let stated = music_primitives::BeatGrid::new(
                520,
                music_primitives::Bpm::try_from(8_122).unwrap(),
                std::num::NonZeroU8::new(4).unwrap(),
            );
            assert_ne!(stated.beat_ms(200), real.beat_ms(200));
            // ...so the XML's anchors are not on the one grid it can state.
            let d = deviation(&set);
            assert_eq!(d.cause, DeviationCause::OffGrid);
            assert_eq!(
                d.anchor, 1,
                "already 100 beats on, the stated grid is 4 ms off"
            );
        }

        /// The case the legacy rule is for: 128 BPM is 468.75 ms a beat, so the second bar's
        /// 937.5 ms is stated as 0.937. The stated tempo with a whole-ms anchor at 0 has it
        /// half a ms off, within the tolerance: constant at 128.00 from 0, not a lattice at
        /// another tempo or a fractional anchor.
        #[test]
        fn anchors_half_a_ms_from_the_stated_lattice_are_constant_at_the_stated_tempo() {
            let set = TempoSet::new(vec![at(0.0, 128.0, 4, 1), at(0.937, 128.0, 4, 3)]);
            let grid = constant(&set, None);
            assert_eq!(grid.lattice.first_beat_ns(), 0);
            assert_eq!(grid.lattice.nano_bpm().get(), 128_000_000_000);
        }

        #[test]
        fn no_anchors_is_absent() {
            assert_eq!(TempoSet::default().classify(Some(128.0)), TempoKind::Absent);
        }

        #[test]
        fn later_anchors_on_the_first_anchors_grid_are_constant() {
            // 60 beats on: bar position 1. 62 beats on: bar position 3.
            assert!(is_constant(&two(at(30.0, 120.0, 4, 1))));
            assert!(is_constant(&two(at(31.0, 120.0, 4, 3))));
            // A missing Bpm reads as AverageBpm.
            let mut no_bpm = at(30.0, 120.0, 4, 1);
            no_bpm.bpm = None;
            let grid = constant(&two(no_bpm), Some(120.0));
            assert_eq!(grid.lattice.bpm().as_hundredths(), 12_000);
        }

        fn deviation(set: &TempoSet) -> Deviation {
            match set.classify(None) {
                TempoKind::Variable(d) => d,
                other => panic!("variable expected, got {other:?}"),
            }
        }

        #[test]
        fn an_anchor_off_the_grid_is_variable() {
            let d = deviation(&two(at(30.1, 120.0, 4, 1)));
            assert_eq!(d.anchor, 1);
            assert_eq!(d.cause, DeviationCause::OffGrid);
            // 100 ms off the stated lattice, which a lattice at another tempo has (the beats
            // decide the tempo): the XML's grid, at the stated one, is off it, with no offset.
            assert_eq!(d.worst_offset_ms, None, "{d:?}");
        }

        #[test]
        fn a_bpm_change_is_variable() {
            let d = deviation(&two(at(30.0, 121.0, 4, 1)));
            assert_eq!((d.anchor, d.cause), (1, DeviationCause::Bpm));
        }

        #[test]
        fn a_bpm_equal_to_two_decimals_is_the_same_bpm() {
            assert!(is_constant(&two(at(30.0, 120.004, 4, 1))));
        }

        #[test]
        fn a_meter_change_is_variable() {
            let d = deviation(&two(at(30.0, 120.0, 3, 1)));
            assert_eq!(d.cause, DeviationCause::Meter);
        }

        #[test]
        fn a_battito_that_breaks_the_bar_position_is_variable() {
            // On the grid (62 beats on) but the bar position is 3, not 1.
            let d = deviation(&two(at(31.0, 120.0, 4, 1)));
            assert_eq!((d.anchor, d.cause), (1, DeviationCause::BarPosition));
            assert_eq!(d.worst_offset_ms, None, "a bar position has no offset");
        }

        /// The old 5 ms tolerance is gone (ADR-069): an anchor is on the grid when the grid has
        /// it on its very ms, so one ms off a beat of the first anchor's grid is already off.
        #[test]
        fn a_few_milliseconds_off_the_grid_is_off_it() {
            for off in [30.003, 29.997, 30.005, 29.995] {
                let d = deviation(&two(at(off, 120.0, 4, 1)));
                assert_eq!((d.anchor, d.cause), (1, DeviationCause::OffGrid), "{off}");
            }
        }

        /// A millisecond over 60 beats would be a real tempo 0.004 BPM off the stated one, which
        /// a finer lattice could have. An XML's grid is written at the stated hundredths and a
        /// whole-ms anchor, so it is constant only when that grid has every anchor on its ms:
        /// a drift of 1 ms or more is variable (the XML import is to be retired).
        #[test]
        fn a_millisecond_of_drift_is_variable_because_the_written_grid_would_miss_it() {
            let d = deviation(&two(at(30.001, 120.0, 4, 1)));
            assert_eq!((d.anchor, d.cause), (1, DeviationCause::OffGrid));
            assert_eq!(
                d.worst_offset_ms, None,
                "a finer lattice exists: no offset to name"
            );
        }

        #[test]
        fn a_whole_ms_inizio_is_the_ms_the_lattice_has() {
            // Inizio has 3 decimals: 30.000 is the ms 30000, and 0.0004 rounds to 0 ms.
            assert!(is_constant(&two(at(30.0004, 120.0, 4, 1))));
        }

        #[test]
        fn the_first_breaking_anchor_is_named_and_the_worst_offset_is_the_largest() {
            let set = TempoSet::new(vec![
                at(0.0, 120.0, 4, 1),
                at(30.0, 120.0, 4, 1),  // fine
                at(60.02, 120.0, 4, 1), // 20 ms off: first to break
                at(90.2, 120.0, 4, 1),  // 200 ms off: worst
            ]);
            let d = deviation(&set);
            assert_eq!((d.anchor, d.cause), (2, DeviationCause::OffGrid));
            // The offset is the best lattice's error at any tempo for the anchors up to the one
            // that breaks it (0, 30 000 and 60 020 ms: the middle is 10 ms off the line through
            // the ends, so 5 ms from the best one).
            let offset = d.worst_offset_ms.expect("an off-grid anchor has an offset");
            assert!((offset - 5.0).abs() < 0.05, "{d:?}");
            // A Bpm or Metro change has none.
            assert_eq!(deviation(&two(at(30.0, 121.0, 4, 1))).worst_offset_ms, None);
        }

        #[test]
        fn xml_never_writes_a_placeholder_tempo_when_there_is_no_anchor() {
            // The track has a BPM but no grid: no TEMPO, so rekordbox analyses it.
            let xml = make_test_library().to_xml();
            assert!(!xml.contains("<TEMPO"), "no placeholder TEMPO: {xml}");
            assert!(xml.contains("AverageBpm=\"128.00\""));
        }

        #[test]
        fn xml_tempo_absent_when_no_bpm() {
            let lib = RekordboxLibrary {
                tracks: vec![RekordboxTrack {
                    track_id: 1,
                    name: "No BPM Track".to_string(),
                    artist: "Artist".to_string(),
                    album: "Album".to_string(),
                    genre: "".to_string(),
                    kind: "MP3 File".to_string(),
                    size: 1000,
                    total_time: 180,
                    average_bpm: None,
                    tonality: None,
                    track_number: None,
                    disc_number: None,
                    year: None,
                    label: None,
                    comment: None,
                    date_added: None,
                    bitrate: None,
                    sample_rate: None,
                    location: "file://localhost/music/nobpm.mp3".to_string(),
                    tempo: GridEvidence::default(),
                    rating: 0,
                    cues: Default::default(),
                    ..Default::default()
                }],
                playlists: vec![],
            };
            let xml = lib.to_xml();
            assert!(
                !xml.contains("<TEMPO"),
                "TEMPO should not appear when BPM is None"
            );
            // Self-closing track tag
            assert!(
                xml.contains("/>"),
                "track should be self-closing when no BPM"
            );
        }

        #[test]
        fn xml_playlist_structure() {
            let xml = make_test_library().to_xml();
            assert!(
                xml.contains("NODE Name=\"My Set\""),
                "playlist name missing"
            );
            assert!(
                xml.contains("TRACK Key=\"1\""),
                "playlist track ref missing"
            );
        }

        #[test]
        fn xml_empty_playlists_section() {
            let lib = RekordboxLibrary {
                tracks: vec![],
                playlists: vec![],
            };
            let xml = lib.to_xml();
            assert!(
                xml.contains("<NODE Type=\"0\" Name=\"ROOT\" Count=\"0\"/>"),
                "empty playlists should have Count=0 self-closing NODE"
            );
        }

        #[test]
        fn xml_escape_special_chars() {
            let lib = RekordboxLibrary {
                tracks: vec![RekordboxTrack {
                    track_id: 1,
                    name: "Track & \"More\"".to_string(),
                    artist: "Artist <Test>".to_string(),
                    album: "Album".to_string(),
                    genre: "".to_string(),
                    kind: "MP3 File".to_string(),
                    size: 1000,
                    total_time: 180,
                    average_bpm: None,
                    tonality: None,
                    track_number: None,
                    disc_number: None,
                    year: None,
                    label: None,
                    comment: None,
                    date_added: None,
                    bitrate: None,
                    sample_rate: None,
                    location: "file://localhost/music/track.mp3".to_string(),
                    tempo: GridEvidence::default(),
                    rating: 0,
                    cues: Default::default(),
                    ..Default::default()
                }],
                playlists: vec![],
            };
            let xml = lib.to_xml();
            assert!(
                xml.contains("Name=\"Track &amp; &quot;More&quot;\""),
                "& and \" not escaped in name"
            );
            assert!(
                xml.contains("Artist=\"Artist &lt;Test&gt;\""),
                "< and > not escaped in artist"
            );
        }

        #[test]
        fn xml_zero_entry_collection_is_valid() {
            let lib = RekordboxLibrary {
                tracks: vec![],
                playlists: vec![],
            };
            let xml = lib.to_xml();
            assert!(xml.contains("COLLECTION Entries=\"0\""), "zero entry count");
        }

        #[test]
        fn xml_tempo_anchor_uses_real_inizio_when_some() {
            let lib = RekordboxLibrary {
                tracks: vec![RekordboxTrack {
                    track_id: 1,
                    name: "T".to_string(),
                    artist: "A".to_string(),
                    album: "".to_string(),
                    genre: "".to_string(),
                    kind: "AIFF File".to_string(),
                    size: 1000,
                    total_time: 300,
                    average_bpm: Some(128.0),
                    tonality: None,
                    track_number: None,
                    disc_number: None,
                    year: None,
                    label: None,
                    comment: None,
                    date_added: None,
                    bitrate: None,
                    sample_rate: None,
                    location: "file://localhost/music/t.aiff".to_string(),
                    tempo: TempoSet::single(TempoAnchor {
                        inizio_seconds: 1.5,
                        ..Default::default()
                    })
                    .into(),
                    rating: 0,
                    cues: Default::default(),
                    ..Default::default()
                }],
                playlists: vec![],
            };
            let xml = lib.to_xml();
            assert!(
                xml.contains("<TEMPO Inizio=\"1.500\" Bpm=\"128.00\""),
                "real Inizio should be used: {xml}"
            );
        }

        #[test]
        fn xml_loop_position_mark_includes_end_attribute() {
            let lib = RekordboxLibrary {
                tracks: vec![RekordboxTrack {
                    track_id: 1,
                    name: "T".to_string(),
                    artist: "A".to_string(),
                    album: "".to_string(),
                    genre: "".to_string(),
                    kind: "AIFF File".to_string(),
                    size: 1000,
                    total_time: 300,
                    average_bpm: Some(128.0),
                    tonality: None,
                    track_number: None,
                    disc_number: None,
                    year: None,
                    label: None,
                    comment: None,
                    date_added: None,
                    bitrate: None,
                    sample_rate: None,
                    location: "file://localhost/music/t.aiff".to_string(),
                    tempo: GridEvidence::default(),
                    rating: 0,
                    cues: Cues::Stated(vec![PositionMark {
                        name: "Loop".to_string(),
                        mark_type: 4,
                        start_seconds: 10.0,
                        end_seconds: Some(12.0),
                        num: 0,
                    }]),
                    ..Default::default()
                }],
                playlists: vec![],
            };
            let xml = lib.to_xml();
            assert!(xml.contains("Type=\"4\""), "loop type should be 4");
            assert!(
                xml.contains("End=\"12.000\""),
                "loop should have End attribute: {xml}"
            );
            assert!(
                xml.contains("Start=\"10.000\""),
                "loop should have Start attribute"
            );
        }

        #[test]
        fn xml_memory_cue_has_num_minus_one_and_no_end() {
            let lib = RekordboxLibrary {
                tracks: vec![RekordboxTrack {
                    track_id: 1,
                    name: "T".to_string(),
                    artist: "A".to_string(),
                    album: "".to_string(),
                    genre: "".to_string(),
                    kind: "AIFF File".to_string(),
                    size: 1000,
                    total_time: 300,
                    average_bpm: Some(128.0),
                    tonality: None,
                    track_number: None,
                    disc_number: None,
                    year: None,
                    label: None,
                    comment: None,
                    date_added: None,
                    bitrate: None,
                    sample_rate: None,
                    location: "file://localhost/music/t.aiff".to_string(),
                    tempo: GridEvidence::default(),
                    rating: 0,
                    cues: Cues::Stated(vec![PositionMark {
                        name: "Intro".to_string(),
                        mark_type: 0,
                        start_seconds: 5.5,
                        end_seconds: None,
                        num: -1,
                    }]),
                    ..Default::default()
                }],
                playlists: vec![],
            };
            let xml = lib.to_xml();
            assert!(xml.contains("Num=\"-1\""), "memory cue Num should be -1");
            assert!(!xml.contains("End="), "non-loop should not have End attr");
        }

        #[test]
        fn xml_no_position_marks_produces_no_position_mark_element() {
            // Tracks with BPM but no cues: no POSITION_MARK, just TEMPO, then /TRACK
            let xml = make_test_library().to_xml();
            assert!(
                !xml.contains("POSITION_MARK"),
                "no marks → no POSITION_MARK element"
            );
        }

        #[test]
        fn xml_writes_the_rating_of_the_track() {
            let mut library = make_test_library();
            library.tracks[0].rating = 204;
            let xml = library.to_xml();
            assert!(xml.contains(" Rating=\"204\""), "{xml}");
            assert!(!xml.contains(" Rating=\"0\""), "no hardcoded rating: {xml}");
        }
    }
}

// =============================================================================
// parse module — parse Rekordbox XML into RekordboxLibrary
// =============================================================================

pub mod parse {
    use super::xml::{
        flatten_playlists, GridEvidence, PlaylistNode, PositionMark, RekordboxLibrary,
        RekordboxTrack, TempoAnchor,
    };
    use quick_xml::events::Event;
    use quick_xml::reader::Reader;
    use thiserror::Error;

    #[derive(Debug, Error)]
    pub enum ParseError {
        #[error("XML parse error: {0}")]
        Xml(#[from] quick_xml::Error),

        #[error("UTF-8 error: {0}")]
        Utf8(#[from] std::str::Utf8Error),
    }

    /// Strip `file://localhost` prefix and percent-decode a Rekordbox location URI.
    ///
    /// Reverse of `path_uri::path_to_file_uri`.
    pub fn parse_location(location: &str) -> Option<String> {
        let path = location
            .strip_prefix("file://localhost")
            .or_else(|| location.strip_prefix("file://"))?;
        Some(percent_decode(path))
    }

    fn percent_decode(s: &str) -> String {
        // Decode to bytes first: `%C3%B6` is one UTF-8 character, not two.
        let mut out: Vec<u8> = Vec::with_capacity(s.len());
        let bytes = s.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i] == b'%' && i + 2 < bytes.len() {
                if let (Some(h), Some(l)) = (char_to_hex(bytes[i + 1]), char_to_hex(bytes[i + 2])) {
                    out.push(h * 16 + l);
                    i += 3;
                    continue;
                }
            }
            out.push(bytes[i]);
            i += 1;
        }
        // Bytes that are not valid UTF-8 (a Latin-1 filename) become one char per
        // byte, so nothing is lost the way U+FFFD would lose it.
        let mut decoded = String::with_capacity(out.len());
        for chunk in out.utf8_chunks() {
            decoded.push_str(chunk.valid());
            decoded.extend(chunk.invalid().iter().map(|&b| b as char));
        }
        decoded
    }

    fn char_to_hex(b: u8) -> Option<u8> {
        match b {
            b'0'..=b'9' => Some(b - b'0'),
            b'a'..=b'f' => Some(b - b'a' + 10),
            b'A'..=b'F' => Some(b - b'A' + 10),
            _ => None,
        }
    }

    fn attr_str(attrs: &quick_xml::events::attributes::Attributes, name: &[u8]) -> Option<String> {
        let mut result = None;
        for a in attrs.clone().flatten() {
            if a.key.as_ref() == name {
                if let Ok(val) = a.unescape_value() {
                    result = Some(val.into_owned());
                }
                break;
            }
        }
        result
    }

    fn attr_u32(attrs: &quick_xml::events::attributes::Attributes, name: &[u8]) -> Option<u32> {
        attr_str(attrs, name).and_then(|s| s.parse().ok())
    }

    fn attr_f32(attrs: &quick_xml::events::attributes::Attributes, name: &[u8]) -> Option<f32> {
        attr_str(attrs, name).and_then(|s| s.parse().ok())
    }

    /// Parse a Rekordbox XML export into a `RekordboxLibrary`.
    ///
    /// Parse tolerantly — skips unknown elements, uses defaults for missing optional attributes.
    pub fn parse_xml(xml: &str) -> Result<RekordboxLibrary, ParseError> {
        let mut reader = Reader::from_str(xml);
        reader.config_mut().trim_text(true);

        let mut tracks: Vec<RekordboxTrack> = Vec::new();
        let mut roots: Vec<PlaylistNode> = Vec::new();

        #[derive(PartialEq, Clone, Copy)]
        enum Section {
            Other,
            Collection,
            Playlists,
        }

        let mut section = Section::Other;

        // True while the reader is positioned inside a paired <TRACK>...</TRACK>
        // element in the Collection section (i.e. TRACK with child elements).
        // Self-closing TRACKs never set this flag.
        let mut in_collection_track = false;

        // The open NODEs, innermost last; a closed node goes into its parent or the roots.
        // Folders and ROOT are folder nodes (not emitted as playlists).
        let mut playlist_stack: Vec<PlaylistNode> = Vec::new();
        let mut node_depth: u32 = 0;

        loop {
            match reader.read_event()? {
                Event::Eof => break,

                // Empty elements are self-closing: <TAG ... />
                // They never get an End event, so handle them separately
                Event::Empty(e) => {
                    let name_bytes = e.name().into_inner().to_vec();
                    let tag_name = std::str::from_utf8(&name_bytes)?;
                    match tag_name {
                        "TRACK" if section == Section::Collection => {
                            process_collection_track(&e, &mut tracks)?;
                            // Self-closing TRACK: no children, flag stays false.
                        }
                        "TRACK" if section == Section::Playlists => {
                            let attrs = e.attributes();
                            let key = attr_u32(&attrs, b"Key").unwrap_or(0);
                            if let Some(PlaylistNode::Playlist { track_ids, .. }) =
                                playlist_stack.last_mut()
                            {
                                track_ids.push(key);
                            }
                        }
                        "NODE" if section == Section::Playlists => {
                            // Self-closing NODE (empty folder or empty playlist)
                            let attrs = e.attributes();
                            let node_type = attr_str(&attrs, b"Type").unwrap_or_default();
                            let node_name = attr_str(&attrs, b"Name").unwrap_or_default();
                            let top_level = playlist_stack.is_empty();
                            attach(
                                &mut playlist_stack,
                                &mut roots,
                                new_node(&node_type, node_name, top_level),
                            );
                        }
                        // TEMPO and POSITION_MARK are self-closing children of a paired TRACK
                        // in the COLLECTION section only.  The dual guard prevents a malformed
                        // TRACK missing its </TRACK> end tag from leaking in_collection_track
                        // into the PLAYLISTS section.
                        "TEMPO" if section == Section::Collection && in_collection_track => {
                            if let Some(track) = tracks.last_mut() {
                                // Every anchor is kept, in file order.
                                {
                                    let attrs = e.attributes();
                                    if let Some(inizio) = attr_str(&attrs, b"Inizio")
                                        .and_then(|s| s.parse::<f64>().ok())
                                    {
                                        track.tempo.push(TempoAnchor {
                                            inizio_seconds: inizio,
                                            bpm: attr_str(&attrs, b"Bpm")
                                                .and_then(|s| s.parse::<f32>().ok()),
                                            metro_numerator: attr_str(&attrs, b"Metro").and_then(
                                                |s| {
                                                    s.split_once('/')?
                                                        .0
                                                        .trim()
                                                        .parse::<std::num::NonZeroU8>()
                                                        .ok()
                                                },
                                            ),
                                            battito: attr_str(&attrs, b"Battito")
                                                .and_then(|s| s.trim().parse::<u8>().ok()),
                                        });
                                    }
                                }
                            }
                        }
                        "POSITION_MARK"
                            if section == Section::Collection && in_collection_track =>
                        {
                            if let Some(track) = tracks.last_mut() {
                                let attrs = e.attributes();
                                let name = attr_str(&attrs, b"Name").unwrap_or_default();
                                let mark_type = attr_str(&attrs, b"Type")
                                    .and_then(|s| s.parse::<i32>().ok())
                                    .unwrap_or(0);
                                let start_seconds = attr_str(&attrs, b"Start")
                                    .and_then(|s| s.parse::<f64>().ok())
                                    .unwrap_or(0.0);
                                let end_seconds =
                                    attr_str(&attrs, b"End").and_then(|s| s.parse::<f64>().ok());
                                let num = attr_str(&attrs, b"Num")
                                    .and_then(|s| s.parse::<i32>().ok())
                                    .unwrap_or(0);
                                if let Some(marks) = track.cues.stated_mut() {
                                    marks.push(PositionMark {
                                        name,
                                        mark_type,
                                        start_seconds,
                                        end_seconds,
                                        num,
                                    });
                                }
                            }
                        }
                        _ => {}
                    }
                }

                Event::Start(e) => {
                    let name_bytes = e.name().into_inner().to_vec();
                    let tag_name = std::str::from_utf8(&name_bytes)?;
                    match tag_name {
                        "COLLECTION" => {
                            section = Section::Collection;
                        }
                        "PLAYLISTS" => {
                            section = Section::Playlists;
                        }
                        "TRACK" if section == Section::Collection => {
                            // Paired TRACK (has children: TEMPO, POSITION_MARK, …)
                            process_collection_track(&e, &mut tracks)?;
                            in_collection_track = true;
                        }
                        "NODE" if section == Section::Playlists => {
                            let attrs = e.attributes();
                            let node_type = attr_str(&attrs, b"Type").unwrap_or_default();
                            let node_name = attr_str(&attrs, b"Name").unwrap_or_default();
                            node_depth += 1;
                            // Anything but a playlist is a folder or ROOT.
                            let top_level = playlist_stack.is_empty();
                            playlist_stack.push(new_node(&node_type, node_name, top_level));
                        }
                        _ => {}
                    }
                }

                Event::End(e) => {
                    let name_bytes = e.name().into_inner().to_vec();
                    let tag_name = std::str::from_utf8(&name_bytes)?;
                    match tag_name {
                        "COLLECTION" => {
                            section = Section::Other;
                            // Reset the flag so a TRACK that leaked through a missing
                            // </TRACK> end tag cannot bleed into the PLAYLISTS section.
                            in_collection_track = false;
                        }
                        "PLAYLISTS" => {
                            section = Section::Other;
                        }
                        "TRACK" if in_collection_track => {
                            in_collection_track = false;
                        }
                        "NODE" if section == Section::Playlists && node_depth > 0 => {
                            node_depth -= 1;
                            if let Some(node) = playlist_stack.pop() {
                                attach(&mut playlist_stack, &mut roots, node);
                            }
                        }
                        _ => {}
                    }
                }
                _ => {}
            }
        }

        // Nodes still open at the end (a truncated file) are not playlists, but the playlists
        // closed inside them are.
        while let Some(open) = playlist_stack.pop() {
            attach(&mut playlist_stack, &mut roots, open.into_folder());
        }

        Ok(RekordboxLibrary {
            tracks,
            playlists: flatten_playlists(roots),
        })
    }

    /// A `<NODE>`: `Type="1"` is a playlist, anything else a folder. The folder at the top
    /// (`top_level`: no node is open) is rekordbox's `ROOT`: it is unnamed, so it is no part of
    /// a playlist's path.
    fn new_node(node_type: &str, name: String, top_level: bool) -> PlaylistNode {
        if node_type == "1" {
            PlaylistNode::playlist(name, Vec::new())
        } else if top_level {
            PlaylistNode::folder(Vec::new())
        } else {
            PlaylistNode::named_folder(name, Vec::new())
        }
    }

    /// Puts a closed node into the open node above it, or the roots when none is open.
    fn attach(open: &mut [PlaylistNode], roots: &mut Vec<PlaylistNode>, node: PlaylistNode) {
        match open.last_mut() {
            Some(parent) => parent.children_mut().push(node),
            None => roots.push(node),
        }
    }

    fn process_collection_track(
        e: &quick_xml::events::BytesStart,
        tracks: &mut Vec<RekordboxTrack>,
    ) -> Result<(), ParseError> {
        let attrs = e.attributes();
        let track_id = attr_u32(&attrs, b"TrackID").unwrap_or(0);
        let name = attr_str(&attrs, b"Name").unwrap_or_default();
        let artist = attr_str(&attrs, b"Artist").unwrap_or_default();
        let album = attr_str(&attrs, b"Album").unwrap_or_default();
        let genre = attr_str(&attrs, b"Genre").unwrap_or_default();
        let kind = attr_str(&attrs, b"Kind").unwrap_or_default();
        let size = attr_str(&attrs, b"Size")
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(0);
        let total_time = attr_u32(&attrs, b"TotalTime").unwrap_or(0);
        let average_bpm = attr_f32(&attrs, b"AverageBpm");
        let tonality = attr_str(&attrs, b"Tonality");
        let track_number = attr_u32(&attrs, b"TrackNumber");
        let disc_number = attr_u32(&attrs, b"DiscNumber");
        let year = attr_str(&attrs, b"Year");
        let label = attr_str(&attrs, b"Label");
        let comment = attr_str(&attrs, b"Comments");
        let date_added = attr_str(&attrs, b"DateAdded");
        let bitrate = attr_u32(&attrs, b"BitRate");
        let sample_rate = attr_u32(&attrs, b"SampleRate");
        let location = attr_str(&attrs, b"Location").unwrap_or_default();
        let rating = attr_u32(&attrs, b"Rating").unwrap_or(0);

        tracks.push(RekordboxTrack {
            track_id,
            name,
            artist,
            album,
            genre,
            kind,
            size,
            total_time,
            average_bpm,
            tonality,
            track_number,
            disc_number,
            year: year.filter(|s| !s.is_empty()),
            label: label.filter(|s| !s.is_empty()),
            comment: comment.filter(|s| !s.is_empty()),
            date_added: date_added.filter(|s| !s.is_empty()),
            bitrate,
            sample_rate,
            location,
            tempo: GridEvidence::default(),
            rating,
            cues: Default::default(),
            ..Default::default()
        });
        Ok(())
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use pretty_assertions::assert_eq;

        const SAMPLE_XML: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<DJ_PLAYLISTS Version="1.0.0">
  <PRODUCT Name="rekordbox" Version="6.0.0" Company="AlphaTheta"/>
  <COLLECTION Entries="2">
    <TRACK TrackID="1" Name="Test Track" Artist="Test Artist" Album="Test Album"
           Genre="Techno" Kind="AIFF File" Size="12345678" TotalTime="423"
           AverageBpm="128.00" Tonality="8A" TrackNumber="1" DiscNumber="1"
           Year="2023" Label="Fabric" Comments="great track" Rating="0"
           DateAdded="2024-06-15" BitRate="1411" SampleRate="44100"
           Location="file://localhost/music/Test%20Track.aiff">
      <TEMPO Inizio="0.000" Bpm="128.00" Metro="4/4" Battito="1"/>
    </TRACK>
    <TRACK TrackID="2" Name="Another Track" Artist="Another Artist" Album=""
           Genre="" Kind="WAV File" Size="9000000" TotalTime="360"
           Location="file://localhost/music/another.wav"/>
  </COLLECTION>
  <PLAYLISTS>
    <NODE Type="0" Name="ROOT" Count="1">
      <NODE Name="My Set" Type="1" KeyType="0" Entries="2">
        <TRACK Key="1"/>
        <TRACK Key="2"/>
      </NODE>
    </NODE>
  </PLAYLISTS>
</DJ_PLAYLISTS>"#;

        #[test]
        fn parse_xml_collection_tracks() {
            let lib = parse_xml(SAMPLE_XML).unwrap();
            assert_eq!(lib.tracks.len(), 2);
            let t = &lib.tracks[0];
            assert_eq!(t.track_id, 1);
            assert_eq!(t.name, "Test Track");
            assert_eq!(t.artist, "Test Artist");
            assert_eq!(t.album, "Test Album");
            assert_eq!(t.genre, "Techno");
            assert_eq!(t.kind, "AIFF File");
            assert_eq!(t.size, 12345678);
            assert_eq!(t.total_time, 423);
            assert!((t.average_bpm.unwrap() - 128.0).abs() < 0.01);
            assert_eq!(t.tonality.as_deref(), Some("8A"));
            assert_eq!(t.track_number, Some(1));
            assert_eq!(t.disc_number, Some(1));
            assert_eq!(t.year.as_deref(), Some("2023"));
            assert_eq!(t.label.as_deref(), Some("Fabric"));
            assert_eq!(t.comment.as_deref(), Some("great track"));
            assert_eq!(t.date_added.as_deref(), Some("2024-06-15"));
            assert_eq!(t.bitrate, Some(1411));
            assert_eq!(t.sample_rate, Some(44100));
            assert_eq!(t.location, "file://localhost/music/Test%20Track.aiff");
        }

        #[rstest::rstest]
        #[case::unrated("0", 0)]
        #[case::one_star("51", 51)]
        #[case::five_stars("255", 255)]
        #[case::not_a_number("many", 0)]
        fn parse_xml_reads_the_rating(#[case] attr: &str, #[case] expected: u32) {
            let xml = format!(
                r#"<DJ_PLAYLISTS><COLLECTION Entries="1"><TRACK TrackID="1" Rating="{attr}" Location="file://localhost/a.aiff"/></COLLECTION></DJ_PLAYLISTS>"#
            );
            assert_eq!(parse_xml(&xml).unwrap().tracks[0].rating, expected);
        }

        #[test]
        fn parse_xml_without_a_rating_is_unrated() {
            let lib = parse_xml(SAMPLE_XML).unwrap();
            assert_eq!(lib.tracks[1].rating, 0);
        }

        #[test]
        fn parse_xml_track_with_minimal_attributes() {
            let lib = parse_xml(SAMPLE_XML).unwrap();
            let t = &lib.tracks[1];
            assert_eq!(t.track_id, 2);
            assert_eq!(t.name, "Another Track");
            assert!(t.average_bpm.is_none());
            assert!(t.tonality.is_none());
            assert!(t.year.is_none());
            assert!(t.label.is_none());
        }

        #[test]
        fn parse_xml_playlist() {
            let lib = parse_xml(SAMPLE_XML).unwrap();
            assert_eq!(lib.playlists.len(), 1);
            let p = &lib.playlists[0];
            assert_eq!(p.name, "My Set");
            assert_eq!(p.track_ids, vec![1, 2]);
        }

        /// The playlists of `<PLAYLISTS>` content, as (name, track ids).
        fn playlists_of(nodes: &str) -> Vec<(String, Vec<u32>)> {
            let xml = format!(
                "<DJ_PLAYLISTS><COLLECTION Entries=\"0\"></COLLECTION><PLAYLISTS>{nodes}</PLAYLISTS></DJ_PLAYLISTS>"
            );
            parse_xml(&xml)
                .unwrap()
                .playlists
                .into_iter()
                .map(|p| (p.name, p.track_ids))
                .collect()
        }

        fn names(lists: &[(String, Vec<u32>)]) -> Vec<&str> {
            lists.iter().map(|(name, _)| name.as_str()).collect()
        }

        #[test]
        fn parse_xml_gives_each_playlist_the_path_of_its_folders_without_root() {
            let xml = r#"<DJ_PLAYLISTS><COLLECTION Entries="0"></COLLECTION><PLAYLISTS>
                <NODE Type="0" Name="ROOT" Count="2">
                  <NODE Type="0" Name="Sets" Count="2">
                    <NODE Type="0" Name="2026" Count="1">
                      <NODE Type="1" Name="Warm" KeyType="0" Entries="0"/>
                    </NODE>
                    <NODE Type="1" Name="Warm" KeyType="0" Entries="1"><TRACK Key="1"/></NODE>
                  </NODE>
                  <NODE Type="1" Name="Peak" KeyType="0" Entries="0"/>
                </NODE>
              </PLAYLISTS></DJ_PLAYLISTS>"#;
            let paths: Vec<Vec<String>> = parse_xml(xml)
                .unwrap()
                .playlists
                .into_iter()
                .map(|p| p.path)
                .collect();
            let path =
                |parts: &[&str]| -> Vec<String> { parts.iter().map(|s| s.to_string()).collect() };
            assert_eq!(
                paths,
                [
                    path(&["Sets", "2026", "Warm"]),
                    path(&["Sets", "Warm"]),
                    path(&["Peak"])
                ]
            );
        }

        #[test]
        fn parse_xml_flattens_folders_to_leaves_in_document_order() {
            let lists = playlists_of(
                r#"<NODE Type="0" Name="ROOT" Count="2">
                     <NODE Type="0" Name="Folder" Count="2">
                       <NODE Type="1" Name="P1" KeyType="0" Entries="1"><TRACK Key="1"/></NODE>
                       <NODE Type="0" Name="Sub" Count="1">
                         <NODE Type="1" Name="P2" KeyType="0" Entries="2"><TRACK Key="2"/><TRACK Key="3"/></NODE>
                       </NODE>
                     </NODE>
                     <NODE Type="1" Name="P3" KeyType="0" Entries="0"/>
                   </NODE>"#,
            );
            assert_eq!(
                lists,
                [
                    ("P1".to_string(), vec![1]),
                    ("P2".to_string(), vec![2, 3]),
                    ("P3".to_string(), vec![]),
                ]
            );
        }

        #[test]
        fn parse_xml_keeps_the_position_of_a_self_closing_playlist() {
            let lists = playlists_of(
                r#"<NODE Type="0" Name="ROOT">
                     <NODE Type="1" Name="A"><TRACK Key="1"/></NODE>
                     <NODE Type="1" Name="E"/>
                     <NODE Type="1" Name="B"><TRACK Key="2"/></NODE>
                   </NODE>"#,
            );
            assert_eq!(names(&lists), ["A", "E", "B"]);
            assert_eq!(lists[1].1, Vec::<u32>::new());
        }

        #[test]
        fn parse_xml_drops_a_playlist_with_no_name() {
            let lists = playlists_of(
                r#"<NODE Type="0" Name="ROOT">
                     <NODE Type="1" Name=""><TRACK Key="1"/></NODE>
                     <NODE Type="1" Name="A"/>
                   </NODE>"#,
            );
            assert_eq!(names(&lists), ["A"]);
        }

        #[test]
        fn parse_xml_keeps_playlists_closed_before_a_truncated_end() {
            let xml = r#"<DJ_PLAYLISTS><COLLECTION Entries="0"></COLLECTION><PLAYLISTS>
                 <NODE Type="0" Name="ROOT"><NODE Type="0" Name="Folder">
                   <NODE Type="1" Name="P1"><TRACK Key="1"/></NODE>
                   <NODE Type="1" Name="P2"><TRACK Key="2"/>"#;
            let lib = parse_xml(xml).unwrap();
            let lists: Vec<_> = lib.playlists.iter().map(|p| p.name.as_str()).collect();
            assert_eq!(lists, ["P1"]);
        }

        #[test]
        fn parse_location_strips_prefix_and_decodes() {
            assert_eq!(
                parse_location("file://localhost/music/Test%20Track.aiff"),
                Some("/music/Test Track.aiff".to_string())
            );
        }

        #[test]
        fn parse_location_handles_percent_encoded_chars() {
            assert_eq!(
                parse_location("file://localhost/music/Simon%20%26%20Garfunkel/track.mp3"),
                Some("/music/Simon & Garfunkel/track.mp3".to_string())
            );
        }

        #[test]
        fn parse_location_decodes_utf8_sequences() {
            assert_eq!(
                parse_location("file://localhost/music/Bj%C3%B6rk/Cr%C3%A8me.flac"),
                Some("/music/Björk/Crème.flac".to_string())
            );
        }

        #[test]
        fn parse_location_decodes_invalid_utf8_as_latin1() {
            // `%E9` alone is not UTF-8: it is Latin-1 `é`. Valid sequences around it stay.
            assert_eq!(
                parse_location("file://localhost/music/Caf%E9/Bj%C3%B6rk%E9.flac"),
                Some("/music/Café/Björké.flac".to_string())
            );
        }

        #[test]
        fn parse_location_rejects_non_file_uri() {
            assert_eq!(parse_location("http://example.com/track.mp3"), None);
        }

        #[test]
        fn roundtrip_parse_and_generate() {
            use super::super::xml::{RekordboxLibrary, RekordboxPlaylist, RekordboxTrack};

            let original = RekordboxLibrary {
                tracks: vec![RekordboxTrack {
                    track_id: 42,
                    name: "Round Trip".to_string(),
                    artist: "Some Artist".to_string(),
                    album: "An Album".to_string(),
                    genre: "Techno".to_string(),
                    kind: "FLAC File".to_string(),
                    size: 50000000,
                    total_time: 300,
                    average_bpm: Some(130.5),
                    tonality: Some("5B".to_string()),
                    track_number: Some(3),
                    disc_number: None,
                    year: Some("2022".to_string()),
                    label: Some("Some Label".to_string()),
                    comment: None,
                    date_added: Some("2023-01-01".to_string()),
                    bitrate: Some(1411),
                    sample_rate: Some(44100),
                    location: "file://localhost/music/Round%20Trip.flac".to_string(),
                    tempo: GridEvidence::default(),
                    rating: 0,
                    cues: Default::default(),
                    ..Default::default()
                }],
                playlists: vec![RekordboxPlaylist {
                    name: "My Playlist".to_string(),
                    path: vec!["My Playlist".to_string()],
                    track_ids: vec![42],
                }],
            };

            let xml = original.to_xml();
            let parsed = parse_xml(&xml).unwrap();

            assert_eq!(parsed.tracks.len(), 1);
            let t = &parsed.tracks[0];
            assert_eq!(t.track_id, 42);
            assert_eq!(t.name, "Round Trip");
            assert_eq!(t.artist, "Some Artist");
            assert!((t.average_bpm.unwrap() - 130.5).abs() < 0.01);
            assert_eq!(t.tonality.as_deref(), Some("5B"));
            assert_eq!(t.total_time, 300);
            assert_eq!(t.year.as_deref(), Some("2022"));
            assert_eq!(t.label.as_deref(), Some("Some Label"));

            assert_eq!(parsed.playlists.len(), 1);
            assert_eq!(parsed.playlists[0].name, "My Playlist");
            assert_eq!(parsed.playlists[0].track_ids, vec![42]);
        }

        #[test]
        fn attr_str_unescapes_xml_entities() {
            // Titles containing XML entities must be unescaped when parsed so that
            // track matching works correctly (e.g. &apos; → ' and &amp; → &).
            let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<DJ_PLAYLISTS Version="1.0.0">
  <PRODUCT Name="rekordbox" Version="6.0.0" Company="AlphaTheta"/>
  <COLLECTION Entries="1">
    <TRACK TrackID="1" Name="Love Dove (Back to 90&apos;s)" Artist="DJ &amp; Friends"
           Album="" Genre="" Kind="MP3 File" Size="1000000" TotalTime="300"
           Location="file://localhost/music/track.mp3"/>
  </COLLECTION>
  <PLAYLISTS>
    <NODE Type="0" Name="ROOT" Count="0"/>
  </PLAYLISTS>
</DJ_PLAYLISTS>"#;

            let lib = parse_xml(xml).unwrap();
            assert_eq!(lib.tracks.len(), 1);
            let t = &lib.tracks[0];
            assert_eq!(t.name, "Love Dove (Back to 90's)");
            assert_eq!(t.artist, "DJ & Friends");
        }

        // --- TEMPO anchor and POSITION_MARK parsing tests ---

        #[test]
        fn parse_tempo_anchor_from_children() {
            // A TRACK with a TEMPO child having non-zero Inizio must populate tempo_anchor.
            let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<DJ_PLAYLISTS Version="1.0.0">
  <PRODUCT Name="rekordbox" Version="6.0.0" Company="AlphaTheta"/>
  <COLLECTION Entries="1">
    <TRACK TrackID="1" Name="Anchored" Artist="A" Album="" Genre="" Kind="AIFF File"
           Size="1000" TotalTime="300" AverageBpm="128.00"
           Location="file://localhost/music/track.aiff">
      <TEMPO Inizio="1.500" Bpm="128.00" Metro="4/4" Battito="1"/>
    </TRACK>
  </COLLECTION>
  <PLAYLISTS><NODE Type="0" Name="ROOT" Count="0"/></PLAYLISTS>
</DJ_PLAYLISTS>"#;
            let lib = parse_xml(xml).unwrap();
            assert_eq!(lib.tracks.len(), 1);
            let t = &lib.tracks[0];
            let anchor = t.tempo.first().expect("tempo should have an anchor");
            assert!(
                (anchor.inizio_seconds - 1.5).abs() < 1e-9,
                "inizio should be 1.5, got {}",
                anchor.inizio_seconds
            );
        }

        #[test]
        fn parse_tempo_reads_bpm_metro_and_battito() {
            let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<DJ_PLAYLISTS Version="1.0.0">
  <COLLECTION Entries="1">
    <TRACK TrackID="1" Name="T" Artist="A" Album="" Genre="" Kind="AIFF File"
           Size="1000" TotalTime="300" AverageBpm="127.00"
           Location="file://localhost/music/track.aiff">
      <TEMPO Inizio="0.250" Bpm="127.50" Metro="3/4" Battito="3"/>
      <TEMPO Inizio="30.000" Bpm="130.00" Metro="4/4" Battito="1"/>
    </TRACK>
  </COLLECTION>
  <PLAYLISTS><NODE Type="0" Name="ROOT" Count="0"/></PLAYLISTS>
</DJ_PLAYLISTS>"#;
            let lib = parse_xml(xml).unwrap();
            let tempo = &lib.tracks[0].tempo;
            assert_eq!(tempo.anchors().len(), 2, "every anchor is kept");
            let anchor = tempo.first().unwrap();
            assert_eq!(anchor.bpm, Some(127.5));
            assert_eq!(anchor.metro_numerator, std::num::NonZeroU8::new(3));
            assert_eq!(anchor.battito, Some(3));
            assert!((anchor.inizio_seconds - 0.25).abs() < 1e-9);
            assert_eq!(tempo.anchors()[1].bpm, Some(130.0));
        }

        #[test]
        fn parse_tempo_tolerates_missing_or_bad_bpm_metro_battito() {
            let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<DJ_PLAYLISTS Version="1.0.0">
  <COLLECTION Entries="1">
    <TRACK TrackID="1" Name="T" Artist="A" Album="" Genre="" Kind="AIFF File"
           Size="1000" TotalTime="300" Location="file://localhost/music/track.aiff">
      <TEMPO Inizio="1.000" Metro="x/y"/>
    </TRACK>
  </COLLECTION>
  <PLAYLISTS><NODE Type="0" Name="ROOT" Count="0"/></PLAYLISTS>
</DJ_PLAYLISTS>"#;
            let lib = parse_xml(xml).unwrap();
            let anchor = lib.tracks[0].tempo.first().unwrap();
            assert_eq!(anchor.bpm, None);
            assert_eq!(anchor.metro_numerator, None);
            assert_eq!(anchor.battito, None);
        }

        #[test]
        fn parse_position_marks_from_children() {
            let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<DJ_PLAYLISTS Version="1.0.0">
  <PRODUCT Name="rekordbox" Version="6.0.0" Company="AlphaTheta"/>
  <COLLECTION Entries="1">
    <TRACK TrackID="1" Name="Cued" Artist="A" Album="" Genre="" Kind="AIFF File"
           Size="1000" TotalTime="300" AverageBpm="128.00"
           Location="file://localhost/music/track.aiff">
      <TEMPO Inizio="0.000" Bpm="128.00" Metro="4/4" Battito="1"/>
      <POSITION_MARK Name="Intro" Type="0" Start="5.500" Num="-1"/>
      <POSITION_MARK Name="Drop" Type="0" Start="62.000" Num="0"/>
    </TRACK>
  </COLLECTION>
  <PLAYLISTS><NODE Type="0" Name="ROOT" Count="0"/></PLAYLISTS>
</DJ_PLAYLISTS>"#;
            let lib = parse_xml(xml).unwrap();
            let t = &lib.tracks[0];
            let marks = t.cues.marks();
            assert_eq!(marks.len(), 2, "expected 2 position marks");
            let mem_cue = &marks[0];
            assert_eq!(mem_cue.name, "Intro");
            assert_eq!(mem_cue.mark_type, 0);
            assert_eq!(mem_cue.num, -1);
            assert!(
                (mem_cue.start_seconds - 5.5).abs() < 1e-9,
                "start should be 5.5"
            );
            assert!(mem_cue.end_seconds.is_none(), "memory cue has no end");
            let hot_cue = &marks[1];
            assert_eq!(hot_cue.name, "Drop");
            assert_eq!(hot_cue.num, 0);
            assert!((hot_cue.start_seconds - 62.0).abs() < 1e-9);
        }

        #[test]
        fn roundtrip_with_tempo_anchor_and_position_marks() {
            use super::super::xml::{
                Cues, PositionMark, RekordboxLibrary, RekordboxTrack, TempoAnchor, TempoSet,
            };

            let original = RekordboxLibrary {
                tracks: vec![RekordboxTrack {
                    track_id: 1,
                    name: "Anchored Track".to_string(),
                    artist: "DJ Test".to_string(),
                    album: "Test Album".to_string(),
                    genre: "Techno".to_string(),
                    kind: "AIFF File".to_string(),
                    size: 50_000_000,
                    total_time: 420,
                    average_bpm: Some(132.0),
                    tonality: Some("6B".to_string()),
                    track_number: None,
                    disc_number: None,
                    year: None,
                    label: None,
                    comment: None,
                    date_added: None,
                    bitrate: Some(1411),
                    sample_rate: Some(44100),
                    location: "file://localhost/music/anchored.aiff".to_string(),
                    tempo: TempoSet::new(vec![
                        TempoAnchor {
                            inizio_seconds: 0.25,
                            bpm: Some(131.5),
                            metro_numerator: std::num::NonZeroU8::new(3),
                            battito: Some(2),
                        },
                        TempoAnchor {
                            inizio_seconds: 30.0,
                            bpm: Some(131.5),
                            metro_numerator: std::num::NonZeroU8::new(3),
                            battito: Some(1),
                        },
                    ])
                    .into(),
                    rating: 153,
                    cues: Cues::Stated(vec![
                        // memory cue: Num=-1
                        PositionMark {
                            name: "Intro".to_string(),
                            mark_type: 0,
                            start_seconds: 5.5,
                            end_seconds: None,
                            num: -1,
                        },
                        // hot cue: Num=0
                        PositionMark {
                            name: "Drop".to_string(),
                            mark_type: 0,
                            start_seconds: 62.0,
                            end_seconds: None,
                            num: 0,
                        },
                        // loop: Type=4, End set
                        PositionMark {
                            name: "Loop".to_string(),
                            mark_type: 4,
                            start_seconds: 122.0,
                            end_seconds: Some(124.0),
                            num: 1,
                        },
                    ]),
                    ..Default::default()
                }],
                playlists: vec![],
            };

            let xml = original.to_xml();
            let parsed = parse_xml(&xml).unwrap();

            assert_eq!(parsed.tracks.len(), 1);
            let t = &parsed.tracks[0];

            assert_eq!(
                t.tempo.anchors().len(),
                2,
                "a multi-anchor set is written whole"
            );
            assert_eq!(t.tempo, original.tracks[0].tempo);
            let anchor = t.tempo.first().expect("tempo should survive round-trip");
            assert!(
                (anchor.inizio_seconds - 0.25).abs() < 1e-9,
                "inizio round-trips: {}",
                anchor.inizio_seconds
            );
            assert_eq!(
                anchor.bpm,
                Some(131.5),
                "TEMPO Bpm survives, not AverageBpm"
            );
            assert_eq!(anchor.metro_numerator, std::num::NonZeroU8::new(3));
            assert_eq!(anchor.battito, Some(2));

            assert_eq!(t.rating, 153, "the rating survives the round-trip");
            let marks = t.cues.marks();
            assert_eq!(marks.len(), 3, "all 3 marks survive round-trip");

            let mem = &marks[0];
            assert_eq!(mem.name, "Intro");
            assert_eq!(mem.mark_type, 0);
            assert_eq!(mem.num, -1);
            assert!((mem.start_seconds - 5.5).abs() < 1e-9);
            assert!(mem.end_seconds.is_none());

            let hot = &marks[1];
            assert_eq!(hot.name, "Drop");
            assert_eq!(hot.mark_type, 0);
            assert_eq!(hot.num, 0);
            assert!((hot.start_seconds - 62.0).abs() < 1e-9);
            assert!(hot.end_seconds.is_none());

            let lp = &marks[2];
            assert_eq!(lp.name, "Loop");
            assert_eq!(lp.mark_type, 4);
            assert_eq!(lp.num, 1);
            assert!((lp.start_seconds - 122.0).abs() < 1e-9);
            let end = lp.end_seconds.expect("loop end should be Some");
            assert!((end - 124.0).abs() < 1e-9);
        }

        #[test]
        fn parser_tolerates_unknown_position_mark_attrs() {
            // Rekordbox 6 exports include Red/Green/Blue colour attrs — must not crash.
            let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<DJ_PLAYLISTS Version="1.0.0">
  <PRODUCT Name="rekordbox" Version="6.0.0" Company="AlphaTheta"/>
  <COLLECTION Entries="1">
    <TRACK TrackID="1" Name="T" Artist="A" Album="" Genre="" Kind="AIFF File"
           Size="1000" TotalTime="300" AverageBpm="128.00"
           Location="file://localhost/music/t.aiff">
      <TEMPO Inizio="0.000" Bpm="128.00" Metro="4/4" Battito="1"/>
      <POSITION_MARK Name="Hot" Type="0" Start="10.000" Num="0" Red="40" Green="226" Blue="20"/>
    </TRACK>
  </COLLECTION>
  <PLAYLISTS><NODE Type="0" Name="ROOT" Count="0"/></PLAYLISTS>
</DJ_PLAYLISTS>"#;
            let lib = parse_xml(xml).unwrap();
            let marks = lib.tracks[0].cues.marks();
            assert_eq!(
                marks.len(),
                1,
                "mark should be parsed despite unknown attrs"
            );
            assert_eq!(marks[0].name, "Hot");
            assert_eq!(marks[0].num, 0);
        }

        #[test]
        fn parser_keeps_every_tempo_in_file_order() {
            let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<DJ_PLAYLISTS Version="1.0.0">
  <PRODUCT Name="rekordbox" Version="6.0.0" Company="AlphaTheta"/>
  <COLLECTION Entries="1">
    <TRACK TrackID="1" Name="T" Artist="A" Album="" Genre="" Kind="AIFF File"
           Size="1000" TotalTime="300" AverageBpm="128.00"
           Location="file://localhost/music/t.aiff">
      <TEMPO Inizio="1.000" Bpm="128.00" Metro="4/4" Battito="1"/>
      <TEMPO Inizio="2.000" Bpm="128.00" Metro="4/4" Battito="1"/>
    </TRACK>
  </COLLECTION>
  <PLAYLISTS><NODE Type="0" Name="ROOT" Count="0"/></PLAYLISTS>
</DJ_PLAYLISTS>"#;
            let lib = parse_xml(xml).unwrap();
            let inizios: Vec<f64> = lib.tracks[0]
                .tempo
                .anchors()
                .iter()
                .map(|a| a.inizio_seconds)
                .collect();
            assert_eq!(inizios, [1.0, 2.0]);
        }

        #[test]
        fn parse_loop_position_mark_captures_end_seconds() {
            let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<DJ_PLAYLISTS Version="1.0.0">
  <PRODUCT Name="rekordbox" Version="6.0.0" Company="AlphaTheta"/>
  <COLLECTION Entries="1">
    <TRACK TrackID="1" Name="T" Artist="A" Album="" Genre="" Kind="AIFF File"
           Size="1000" TotalTime="300" AverageBpm="128.00"
           Location="file://localhost/music/t.aiff">
      <TEMPO Inizio="0.000" Bpm="128.00" Metro="4/4" Battito="1"/>
      <POSITION_MARK Name="MyLoop" Type="4" Start="32.000" End="34.000" Num="2"/>
    </TRACK>
  </COLLECTION>
  <PLAYLISTS><NODE Type="0" Name="ROOT" Count="0"/></PLAYLISTS>
</DJ_PLAYLISTS>"#;
            let lib = parse_xml(xml).unwrap();
            let mark = &lib.tracks[0].cues.marks()[0];
            assert_eq!(mark.name, "MyLoop");
            assert_eq!(mark.mark_type, 4);
            assert_eq!(mark.num, 2);
            assert!((mark.start_seconds - 32.0).abs() < 1e-9);
            let end = mark.end_seconds.expect("loop must have end_seconds");
            assert!((end - 34.0).abs() < 1e-9);
        }

        #[test]
        fn marks_can_be_added_to_stated_cues_and_never_to_unread_ones() {
            use super::super::xml::{Cues, PositionMark};
            let mark = || PositionMark {
                name: String::new(),
                mark_type: 0,
                start_seconds: 1.0,
                end_seconds: None,
                num: -1,
            };
            let mut stated = Cues::default();
            stated.stated_mut().expect("stated").push(mark());
            assert_eq!(stated, Cues::Stated(vec![mark()]));
            assert_eq!(stated.marks().len(), 1);

            let mut unread = Cues::Unread;
            assert!(unread.stated_mut().is_none());
            assert_eq!(unread, Cues::Unread, "still unread");
            assert!(unread.marks().is_empty() && !unread.is_stated());
        }

        #[test]
        fn parse_self_closing_track_has_empty_position_marks() {
            // Self-closing TRACK (no children, no BPM) must have empty position_marks.
            let lib = parse_xml(SAMPLE_XML).unwrap();
            let t2 = &lib.tracks[1]; // the self-closing track in SAMPLE_XML
            assert!(t2.cues.marks().is_empty());
            assert!(t2.tempo.is_empty());
        }

        #[test]
        fn tempo_and_position_mark_outside_collection_are_ignored() {
            // A malformed XML where COLLECTION is missing its </TRACK> end tag (or where
            // TEMPO/POSITION_MARK appear outside the Collection section) must NOT corrupt
            // the track list.  The section guard prevents bleed-through into PLAYLISTS.
            //
            // This XML has a playlist TRACK (Key="1") followed by a stray TEMPO element.
            // Without the section guard, the stray TEMPO would modify the last collection
            // track's tempo via the leaked in_collection_track flag.
            let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<DJ_PLAYLISTS Version="1.0.0">
  <PRODUCT Name="rekordbox" Version="6.0.0" Company="AlphaTheta"/>
  <COLLECTION Entries="1">
    <TRACK TrackID="1" Name="Real" Artist="A" Album="" Genre="" Kind="AIFF File"
           Size="1000" TotalTime="300" AverageBpm="128.00"
           Location="file://localhost/music/t.aiff">
      <TEMPO Inizio="1.000" Bpm="128.00" Metro="4/4" Battito="1"/>
    </TRACK>
  </COLLECTION>
  <PLAYLISTS>
    <NODE Type="0" Name="ROOT" Count="1">
      <NODE Name="Set" Type="1" KeyType="0" Entries="1">
        <TRACK Key="1"/>
        <TEMPO Inizio="99.000" Bpm="999.00" Metro="4/4" Battito="1"/>
      </NODE>
    </NODE>
  </PLAYLISTS>
</DJ_PLAYLISTS>"#;
            let lib = parse_xml(xml).unwrap();
            assert_eq!(lib.tracks.len(), 1);
            // The stray TEMPO in PLAYLISTS must NOT have overwritten the collection track's anchor.
            assert_eq!(lib.tracks[0].tempo.anchors().len(), 1);
            let anchor = lib.tracks[0]
                .tempo
                .first()
                .expect("anchor from COLLECTION should survive");
            assert!(
                (anchor.inizio_seconds - 1.0).abs() < 1e-9,
                "anchor should be 1.0 from COLLECTION, got {} — stray TEMPO in PLAYLISTS leaked",
                anchor.inizio_seconds
            );
        }
    }
}

// =============================================================================
// merge module — incremental export planning and library merging
// =============================================================================

pub mod merge {
    use std::collections::{HashMap, HashSet};
    use std::path::{Path, PathBuf};

    use super::path_uri::path_to_file_uri;
    use super::xml::{PositionMark, RekordboxLibrary, RekordboxPlaylist, RekordboxTrack, TempoSet};

    /// A playlist to create or replace in the export.
    ///
    /// Passed as a slice to `merge_export`. An entry with both `name` and `locations`
    /// empty is silently skipped (stdin mode passes exactly that).
    #[derive(Debug, Clone)]
    pub struct PlaylistUpdate {
        pub name: String,
        pub locations: Vec<String>,
    }

    #[derive(Debug, Clone)]
    pub struct DesiredTrack {
        pub dest_path: PathBuf,
        pub source_id: String,
    }

    #[derive(Debug, Clone)]
    pub struct PlannedTrack {
        pub dest_path: PathBuf,
        pub source_id: String,
    }

    #[derive(Debug, Clone)]
    pub struct DestPathCollision {
        pub dest_path: PathBuf,
        pub source_ids: Vec<String>,
    }

    #[derive(Debug, Clone)]
    pub struct FormatChange {
        pub existing_location: String,
        pub new_dest_path: PathBuf,
        pub source_id: String,
    }

    #[derive(Debug, Default, Clone)]
    pub struct ExportPlan {
        pub to_download: Vec<PlannedTrack>,
        pub to_skip: Vec<String>,
        pub collisions: Vec<DestPathCollision>,
        pub format_changes: Vec<FormatChange>,
    }

    /// A track ready to be merged — every field except `track_id`, which
    /// `merge_export` assigns based on final ordering. Callers cannot
    /// supply a track_id, making the unassigned-id state unrepresentable.
    #[derive(Debug, Clone)]
    pub struct RefreshedTrack {
        pub name: String,
        pub artist: String,
        pub album: String,
        pub genre: String,
        pub kind: String,
        pub size: u64,
        pub total_time: u32,
        pub average_bpm: Option<f32>,
        pub tonality: Option<String>,
        pub track_number: Option<u32>,
        pub disc_number: Option<u32>,
        pub year: Option<String>,
        pub label: Option<String>,
        pub comment: Option<String>,
        pub date_added: Option<String>,
        pub bitrate: Option<u32>,
        pub sample_rate: Option<u32>,
        pub location: String,
        /// MDMA's stored beat grid as TEMPO; empty when MDMA has none (the existing
        /// TEMPO of the track is then kept).
        pub tempo: TempoSet,
        /// The `Rating` to write: 0, 51, 102, 153, 204 or 255.
        pub rating: u32,
        pub position_marks: Vec<PositionMark>,
    }

    pub fn plan_export(
        existing: Option<&RekordboxLibrary>,
        desired: &[DesiredTrack],
        disk_check: impl Fn(&Path) -> bool,
    ) -> ExportPlan {
        // Lowercased for case-insensitive lookup at the boundary.
        let existing_locations: HashSet<String> = existing
            .map(|lib| {
                lib.tracks
                    .iter()
                    .map(|t| t.location.to_lowercase())
                    .collect()
            })
            .unwrap_or_default();

        // Build (stem_without_ext, parent) → (location, ext) map for format-change detection.
        // We use the existing location's decoded path for comparison.
        let existing_by_stem: Vec<(PathBuf, String, String)> = existing
            .map(|lib| {
                lib.tracks
                    .iter()
                    .filter_map(|t| {
                        let decoded = super::parse::parse_location(&t.location)?;
                        let p = PathBuf::from(&decoded);
                        let stem = p.with_extension("");
                        let ext = p
                            .extension()
                            .map(|e| e.to_string_lossy().to_lowercase())
                            .unwrap_or_default();
                        Some((stem, t.location.clone(), ext))
                    })
                    .collect()
            })
            .unwrap_or_default();

        // Collision detection: group by dest_path.
        let mut by_dest: HashMap<PathBuf, Vec<String>> = HashMap::new();
        for dt in desired {
            by_dest
                .entry(dt.dest_path.clone())
                .or_default()
                .push(dt.source_id.clone());
        }
        let collisions: Vec<DestPathCollision> = by_dest
            .iter()
            .filter(|(_, ids)| ids.len() >= 2)
            .map(|(path, ids)| DestPathCollision {
                dest_path: path.clone(),
                source_ids: ids.clone(),
            })
            .collect();

        let mut to_skip = Vec::new();
        let mut to_download = Vec::new();
        let mut format_changes = Vec::new();

        for dt in desired {
            let location = path_to_file_uri(&dt.dest_path);

            if existing_locations.contains(&location.to_lowercase()) && disk_check(&dt.dest_path) {
                to_skip.push(location);
            } else {
                // Check for format change: same parent+stem, different extension.
                let desired_stem = dt.dest_path.with_extension("");
                let desired_ext = dt
                    .dest_path
                    .extension()
                    .map(|e| e.to_string_lossy().to_lowercase())
                    .unwrap_or_default();

                for (existing_stem, existing_loc, existing_ext) in &existing_by_stem {
                    if existing_stem == &desired_stem && existing_ext != &desired_ext {
                        format_changes.push(FormatChange {
                            existing_location: existing_loc.clone(),
                            new_dest_path: dt.dest_path.clone(),
                            source_id: dt.source_id.clone(),
                        });
                    }
                }

                to_download.push(PlannedTrack {
                    dest_path: dt.dest_path.clone(),
                    source_id: dt.source_id.clone(),
                });
            }
        }

        ExportPlan {
            to_download,
            to_skip,
            collisions,
            format_changes,
        }
    }

    pub fn merge_export(
        existing: Option<RekordboxLibrary>,
        refreshed: Vec<RefreshedTrack>,
        playlist_updates: &[PlaylistUpdate],
    ) -> RekordboxLibrary {
        // Keyed by lowercased location so that lookups are case-insensitive.
        // The location stored in the RefreshedTrack itself retains its original
        // case and is what gets written to rekordbox.xml.
        let mut refreshed_by_location: HashMap<String, RefreshedTrack> = refreshed
            .into_iter()
            .map(|t| (t.location.to_lowercase(), t))
            .collect();

        // Destructure existing upfront so we can use both tracks and playlists.
        let (existing_tracks, existing_playlists) = existing
            .map(|lib| (lib.tracks, lib.playlists))
            .unwrap_or_default();

        let existing_locations_ordered: Vec<String> =
            existing_tracks.iter().map(|t| t.location.clone()).collect();
        // Lowercased for case-insensitive deduplication at the lookup boundary.
        // The URIs stored in existing_locations_ordered (and ultimately written to
        // rekordbox.xml) retain their original case.
        let existing_locations_set_lower: HashSet<String> = existing_locations_ordered
            .iter()
            .map(|s| s.to_lowercase())
            .collect();

        // Old-id → location for playlist remapping.
        let old_id_to_location: HashMap<u32, String> = existing_tracks
            .iter()
            .map(|t| (t.track_id, t.location.clone()))
            .collect();

        let mut existing_tracks_by_location: HashMap<String, RekordboxTrack> = existing_tracks
            .into_iter()
            .map(|t| (t.location.clone(), t))
            .collect();

        // Ordered locations: existing first, then new from refreshed.
        // Normalise case at the lookup boundary so that a freshly-built URI that
        // differs only in case from an existing URI is recognised as a duplicate.
        let mut ordered_locations = existing_locations_ordered;
        for loc in refreshed_by_location.keys() {
            if !existing_locations_set_lower.contains(&loc.to_lowercase()) {
                ordered_locations.push(loc.clone());
            }
        }

        // Assign sequential ids (1-based). Each location appears exactly once,
        // so .remove is safe and avoids a clone.
        let mut merged: Vec<RekordboxTrack> = Vec::with_capacity(ordered_locations.len());
        for (idx, loc) in ordered_locations.iter().enumerate() {
            let track_id = (idx + 1) as u32;
            // Normalise case at the lookup boundary; refreshed_by_location is keyed
            // by lowercased location.
            let track: RekordboxTrack =
                if let Some(r) = refreshed_by_location.remove(&loc.to_lowercase()) {
                    // MDMA's own grid wins; with none, the TEMPO that rekordbox has for
                    // this track stays.
                    let existing_tempo = existing_tracks_by_location
                        .remove(loc)
                        .map(|t| t.tempo)
                        .unwrap_or_default();
                    let tempo = if r.tempo.is_empty() {
                        existing_tempo
                    } else {
                        r.tempo.into()
                    };
                    RekordboxTrack {
                        track_id,
                        name: r.name,
                        artist: r.artist,
                        album: r.album,
                        genre: r.genre,
                        kind: r.kind,
                        size: r.size,
                        total_time: r.total_time,
                        average_bpm: r.average_bpm,
                        tonality: r.tonality,
                        track_number: r.track_number,
                        disc_number: r.disc_number,
                        year: r.year,
                        label: r.label,
                        comment: r.comment,
                        date_added: r.date_added,
                        bitrate: r.bitrate,
                        sample_rate: r.sample_rate,
                        location: r.location,
                        tempo,
                        rating: r.rating,
                        cues: crate::Cues::Stated(r.position_marks),
                        ..Default::default()
                    }
                } else if let Some(mut existing_track) = existing_tracks_by_location.remove(loc) {
                    existing_track.track_id = track_id;
                    existing_track
                } else {
                    continue;
                };
            merged.push(track);
        }

        // Keyed by lowercased location for case-insensitive lookup.
        let location_to_new_id: HashMap<String, u32> = merged
            .iter()
            .map(|t| (t.location.to_lowercase(), t.track_id))
            .collect();

        // Names of playlists being replaced, for fast lookup.
        let replaced_names: HashSet<&str> =
            playlist_updates.iter().map(|u| u.name.as_str()).collect();

        // Carry over existing playlists not being replaced, remapping track ids.
        let mut rebuilt_playlists: Vec<RekordboxPlaylist> = existing_playlists
            .into_iter()
            .filter(|p| !replaced_names.contains(p.name.as_str()))
            .map(|p| {
                let remapped_ids: Vec<u32> = p
                    .track_ids
                    .iter()
                    .filter_map(|old_id| {
                        let loc = old_id_to_location.get(old_id)?;
                        // Normalise case at the lookup boundary.
                        location_to_new_id.get(&loc.to_lowercase()).copied()
                    })
                    .collect();
                RekordboxPlaylist {
                    name: p.name,
                    path: p.path,
                    track_ids: remapped_ids,
                }
            })
            .collect();

        // Append one new playlist per update, in input order.
        // Skip any update whose name and locations are both empty (stdin mode).
        for update in playlist_updates {
            if update.name.is_empty() && update.locations.is_empty() {
                continue;
            }
            let track_ids: Vec<u32> = update
                .locations
                .iter()
                .filter_map(|loc| {
                    // Normalise case at the lookup boundary.
                    let id = location_to_new_id.get(&loc.to_lowercase()).copied();
                    debug_assert!(
                        id.is_some(),
                        "playlist_updates location not found in merged: {}",
                        loc
                    );
                    id
                })
                .collect();
            rebuilt_playlists.push(RekordboxPlaylist {
                name: update.name.clone(),
                path: vec![update.name.clone()],
                track_ids,
            });
        }

        RekordboxLibrary {
            tracks: merged,
            playlists: rebuilt_playlists,
        }
    }

    #[cfg(test)]
    mod tests {
        use super::super::xml::{
            GridEvidence, RekordboxLibrary, RekordboxPlaylist, RekordboxTrack, TempoAnchor,
            TempoSet,
        };
        use super::*;

        fn make_track(id: u32, location: &str) -> RekordboxTrack {
            RekordboxTrack {
                track_id: id,
                name: format!("Track {}", id),
                artist: "Artist".to_string(),
                album: "Album".to_string(),
                genre: "Techno".to_string(),
                kind: "AIFF File".to_string(),
                size: 1000,
                total_time: 300,
                average_bpm: None,
                tonality: None,
                track_number: None,
                disc_number: None,
                year: None,
                label: None,
                comment: None,
                date_added: None,
                bitrate: None,
                sample_rate: None,
                location: location.to_string(),
                tempo: GridEvidence::default(),
                rating: 0,
                cues: Default::default(),
                ..Default::default()
            }
        }

        fn make_refreshed(name: &str, location: &str) -> RefreshedTrack {
            RefreshedTrack {
                name: name.to_string(),
                artist: "Artist".to_string(),
                album: "Album".to_string(),
                genre: "Techno".to_string(),
                kind: "AIFF File".to_string(),
                size: 1000,
                total_time: 300,
                average_bpm: None,
                tonality: None,
                track_number: None,
                disc_number: None,
                year: None,
                label: None,
                comment: None,
                date_added: None,
                bitrate: None,
                sample_rate: None,
                location: location.to_string(),
                tempo: TempoSet::default(),
                rating: 0,
                position_marks: vec![],
            }
        }

        fn make_library(
            tracks: Vec<RekordboxTrack>,
            playlists: Vec<RekordboxPlaylist>,
        ) -> RekordboxLibrary {
            RekordboxLibrary { tracks, playlists }
        }

        const LOC_A: &str = "file://localhost/music/a.aiff";
        const LOC_B: &str = "file://localhost/music/b.aiff";
        const LOC_C: &str = "file://localhost/music/c.aiff";

        fn pl(name: &str, locations: &[&str]) -> PlaylistUpdate {
            PlaylistUpdate {
                name: name.to_string(),
                locations: locations.iter().map(|s| s.to_string()).collect(),
            }
        }

        #[test]
        fn merge_empty_existing_matches_fresh_export() {
            let refreshed = vec![
                make_refreshed("Track A", LOC_A),
                make_refreshed("Track B", LOC_B),
            ];
            let lib = merge_export(None, refreshed, &[pl("My Set", &[LOC_A, LOC_B])]);
            assert_eq!(lib.tracks.len(), 2);
            assert_eq!(lib.playlists.len(), 1);
            assert_eq!(lib.playlists[0].track_ids.len(), 2);
        }

        #[test]
        fn merge_preserves_untouched_tracks() {
            let existing = make_library(vec![make_track(1, LOC_A), make_track(2, LOC_B)], vec![]);
            // Only refresh LOC_A; LOC_B stays untouched.
            let refreshed_a = make_refreshed("Updated A", LOC_A);
            let lib = merge_export(Some(existing), vec![refreshed_a], &[pl("My Set", &[])]);
            assert_eq!(lib.tracks.len(), 2);
            let b = lib.tracks.iter().find(|t| t.location == LOC_B).unwrap();
            assert_eq!(b.name, "Track 2");
        }

        #[test]
        fn merge_refreshes_metadata_on_reexport() {
            let existing = make_library(vec![make_track(1, LOC_A)], vec![]);
            let mut refreshed = make_refreshed("Fresh Name", LOC_A);
            refreshed.artist = "Fresh Artist".to_string();
            let lib = merge_export(Some(existing), vec![refreshed], &[pl("My Set", &[])]);
            let t = &lib.tracks[0];
            assert_eq!(t.name, "Fresh Name");
            assert_eq!(t.artist, "Fresh Artist");
        }

        #[test]
        fn merge_adds_new_tracks_to_collection() {
            let existing = make_library(vec![make_track(1, LOC_A)], vec![]);
            let new_track = make_refreshed("Track B", LOC_B);
            let lib = merge_export(Some(existing), vec![new_track], &[pl("My Set", &[])]);
            assert_eq!(lib.tracks.len(), 2);
            assert!(lib.tracks.iter().any(|t| t.location == LOC_B));
        }

        #[test]
        fn merge_assigns_sequential_ids() {
            let existing = make_library(vec![make_track(5, LOC_A), make_track(10, LOC_B)], vec![]);
            let refreshed = vec![make_refreshed("Track C", LOC_C)];
            let lib = merge_export(Some(existing), refreshed, &[pl("My Set", &[])]);
            assert_eq!(lib.tracks.len(), 3);
            let mut ids: Vec<u32> = lib.tracks.iter().map(|t| t.track_id).collect();
            ids.sort();
            assert_eq!(ids, vec![1, 2, 3]);
        }

        #[test]
        fn merge_replaces_named_playlist() {
            let existing = make_library(
                vec![make_track(1, LOC_A), make_track(2, LOC_B)],
                vec![RekordboxPlaylist {
                    name: "My Set".to_string(),
                    path: vec!["My Set".to_string()],
                    track_ids: vec![1, 2],
                }],
            );
            // Refresh LOC_C and make it the only entry in the named playlist.
            let refreshed = vec![make_refreshed("Track C", LOC_C)];
            let lib = merge_export(Some(existing), refreshed, &[pl("My Set", &[LOC_C])]);
            let named = lib.playlists.iter().find(|p| p.name == "My Set").unwrap();
            assert_eq!(named.track_ids.len(), 1);
            let c_id = lib
                .tracks
                .iter()
                .find(|t| t.location == LOC_C)
                .unwrap()
                .track_id;
            assert_eq!(named.track_ids[0], c_id);
        }

        #[test]
        fn merge_preserves_other_playlists_with_remapped_ids() {
            let existing = make_library(
                vec![make_track(1, LOC_A), make_track(2, LOC_B)],
                vec![
                    RekordboxPlaylist {
                        name: "Other".to_string(),
                        path: vec!["Other".to_string()],
                        track_ids: vec![1, 2],
                    },
                    RekordboxPlaylist {
                        name: "My Set".to_string(),
                        path: vec!["My Set".to_string()],
                        track_ids: vec![1],
                    },
                ],
            );
            // Add a new track so IDs shift.
            let refreshed = vec![make_refreshed("Track C", LOC_C)];
            let lib = merge_export(Some(existing), refreshed, &[pl("My Set", &[])]);
            // "Other" playlist should survive.
            let other = lib.playlists.iter().find(|p| p.name == "Other").unwrap();
            // Both LOC_A and LOC_B should be resolvable.
            let a_id = lib
                .tracks
                .iter()
                .find(|t| t.location == LOC_A)
                .unwrap()
                .track_id;
            let b_id = lib
                .tracks
                .iter()
                .find(|t| t.location == LOC_B)
                .unwrap()
                .track_id;
            assert!(other.track_ids.contains(&a_id));
            assert!(other.track_ids.contains(&b_id));
        }

        #[test]
        fn merge_named_playlist_creates_if_absent() {
            let existing = make_library(vec![make_track(1, LOC_A)], vec![]);
            let lib = merge_export(Some(existing), vec![], &[pl("New Playlist", &[LOC_A])]);
            assert!(lib.playlists.iter().any(|p| p.name == "New Playlist"));
        }

        #[test]
        fn merge_skips_empty_playlist_name() {
            // stdin mode passes an empty slice — no playlist should be appended.
            let existing = make_library(vec![make_track(1, LOC_A)], vec![]);
            let lib = merge_export(Some(existing), vec![], &[pl("", &[])]);
            assert!(
                lib.playlists.is_empty(),
                "empty name + empty locations must not append a playlist"
            );
        }

        #[test]
        fn merge_export_takes_the_rating_of_the_refreshed_track() {
            let mut refreshed = make_refreshed("Track A", LOC_A);
            refreshed.rating = 102;
            let lib = merge_export(None, vec![refreshed], &[]);
            assert_eq!(lib.tracks[0].rating, 102);
        }

        fn anchor(inizio_seconds: f64) -> TempoAnchor {
            TempoAnchor {
                inizio_seconds,
                bpm: Some(128.0),
                ..Default::default()
            }
        }

        fn set(inizio_seconds: f64) -> TempoSet {
            TempoSet::single(anchor(inizio_seconds))
        }

        /// A grid whose first beat is at 0.000, in 4/4.
        fn zero_grid() -> TempoSet {
            TempoSet::single(TempoAnchor {
                inizio_seconds: 0.0,
                bpm: Some(128.0),
                metro_numerator: std::num::NonZeroU8::new(4),
                battito: Some(1),
            })
        }

        #[test]
        fn merge_export_writes_the_grid_of_the_refreshed_track_over_the_existing_one() {
            let mut existing_track = make_track(1, LOC_A);
            existing_track.tempo = set(0.5).into();
            let mut refreshed = make_refreshed("Track A", LOC_A);
            refreshed.tempo = set(0.018);
            let lib = merge_export(
                Some(make_library(vec![existing_track], vec![])),
                vec![refreshed],
                &[],
            );
            assert_eq!(lib.tracks[0].tempo, set(0.018).into());
        }

        #[test]
        fn merge_export_keeps_the_existing_grid_when_mdma_has_none() {
            let mut existing_track = make_track(1, LOC_A);
            existing_track.tempo = set(0.5).into();
            let refreshed = make_refreshed("Track A", LOC_A);
            assert!(refreshed.tempo.is_empty());
            let lib = merge_export(
                Some(make_library(vec![existing_track], vec![])),
                vec![refreshed],
                &[],
            );
            assert_eq!(lib.tracks[0].tempo, set(0.5).into());
        }

        #[test]
        fn merge_export_of_a_new_track_without_a_grid_has_no_grid() {
            let lib = merge_export(None, vec![make_refreshed("Track A", LOC_A)], &[]);
            assert!(lib.tracks[0].tempo.is_empty());
        }

        #[test]
        fn merge_export_carries_an_existing_grid_at_zero_forward() {
            // 0.000, beat 1, 4/4 is a real grid (rekordbox is the source of truth).
            let mut existing_track = make_track(1, LOC_A);
            existing_track.tempo = zero_grid().into();
            let refreshed = make_refreshed("Track A", LOC_A);
            let lib = merge_export(
                Some(make_library(vec![existing_track], vec![])),
                vec![refreshed],
                &[],
            );
            assert_eq!(lib.tracks[0].tempo, zero_grid().into());
        }

        #[test]
        fn merge_export_passes_a_grid_at_zero_through_too() {
            let mut untouched = make_track(1, LOC_A);
            untouched.tempo = zero_grid().into();
            let mut real = make_track(2, LOC_B);
            real.tempo = set(0.018).into();
            let lib = merge_export(
                Some(make_library(vec![untouched, real], vec![])),
                vec![],
                &[],
            );
            assert_eq!(lib.tracks[0].tempo, zero_grid().into());
            assert_eq!(lib.tracks[1].tempo, set(0.018).into());
        }

        #[test]
        fn merge_export_passes_a_multi_anchor_set_through_whole() {
            let sets = TempoSet::new(vec![anchor(0.018), anchor(30.0)]);
            let mut existing_track = make_track(1, LOC_A);
            existing_track.tempo = sets.clone().into();
            let kept = merge_export(
                Some(make_library(vec![existing_track.clone()], vec![])),
                vec![make_refreshed("Track A", LOC_A)],
                &[],
            );
            assert_eq!(
                kept.tracks[0].tempo,
                sets.clone().into(),
                "kept when MDMA has no grid"
            );
            let passed = merge_export(
                Some(make_library(vec![existing_track], vec![])),
                vec![],
                &[],
            );
            assert_eq!(passed.tracks[0].tempo, sets.into());
        }

        #[test]
        fn merge_export_assigns_ids_to_refreshed_tracks() {
            // Caller cannot supply a track_id (RefreshedTrack has none).
            // Verify merge_export assigns sequential 1-based ids regardless of insertion order.
            let refreshed = vec![
                make_refreshed("Track B", LOC_B),
                make_refreshed("Track A", LOC_A),
            ];
            let lib = merge_export(None, refreshed, &[pl("My Set", &[])]);
            let ids: HashSet<u32> = lib.tracks.iter().map(|t| t.track_id).collect();
            assert_eq!(ids, HashSet::from([1, 2]));
            // Every id must be positive — the sentinel zero is unreachable.
            assert!(lib.tracks.iter().all(|t| t.track_id > 0));
        }

        #[test]
        fn merge_export_updates_multiple_playlists() {
            let refreshed = vec![
                make_refreshed("Track A", LOC_A),
                make_refreshed("Track B", LOC_B),
                make_refreshed("Track C", LOC_C),
            ];
            let lib = merge_export(
                None,
                refreshed,
                &[
                    pl("Set Alpha", &[LOC_A, LOC_B]),
                    pl("Set Beta", &[LOC_B, LOC_C]),
                ],
            );
            assert_eq!(lib.playlists.len(), 2);
            let alpha = lib
                .playlists
                .iter()
                .find(|p| p.name == "Set Alpha")
                .unwrap();
            let beta = lib.playlists.iter().find(|p| p.name == "Set Beta").unwrap();

            let a_id = lib
                .tracks
                .iter()
                .find(|t| t.location == LOC_A)
                .unwrap()
                .track_id;
            let b_id = lib
                .tracks
                .iter()
                .find(|t| t.location == LOC_B)
                .unwrap()
                .track_id;
            let c_id = lib
                .tracks
                .iter()
                .find(|t| t.location == LOC_C)
                .unwrap()
                .track_id;

            assert_eq!(alpha.track_ids, vec![a_id, b_id]);
            assert_eq!(beta.track_ids, vec![b_id, c_id]);
        }

        #[test]
        fn merge_export_replaces_each_named_playlist_independently() {
            const LOC_D: &str = "file://localhost/music/d.aiff";
            let existing = make_library(
                vec![
                    make_track(1, LOC_A),
                    make_track(2, LOC_B),
                    make_track(3, LOC_C),
                ],
                vec![
                    RekordboxPlaylist {
                        name: "A".to_string(),
                        path: vec!["A".to_string()],
                        track_ids: vec![1],
                    },
                    RekordboxPlaylist {
                        name: "B".to_string(),
                        path: vec!["B".to_string()],
                        track_ids: vec![2],
                    },
                    RekordboxPlaylist {
                        name: "C".to_string(),
                        path: vec!["C".to_string()],
                        track_ids: vec![3],
                    },
                ],
            );
            let refreshed = vec![make_refreshed("Track D", LOC_D)];
            let lib = merge_export(
                Some(existing),
                refreshed,
                &[pl("A", &[LOC_D]), pl("B", &[LOC_A, LOC_D])],
            );
            // C must be preserved
            let c_pl = lib.playlists.iter().find(|p| p.name == "C").unwrap();
            let c_id = lib
                .tracks
                .iter()
                .find(|t| t.location == LOC_C)
                .unwrap()
                .track_id;
            assert_eq!(c_pl.track_ids, vec![c_id]);

            // A and B replaced
            let a_pl = lib.playlists.iter().find(|p| p.name == "A").unwrap();
            let d_id = lib
                .tracks
                .iter()
                .find(|t| t.location == LOC_D)
                .unwrap()
                .track_id;
            assert_eq!(a_pl.track_ids, vec![d_id]);

            let b_pl = lib.playlists.iter().find(|p| p.name == "B").unwrap();
            let a_id = lib
                .tracks
                .iter()
                .find(|t| t.location == LOC_A)
                .unwrap()
                .track_id;
            assert_eq!(b_pl.track_ids, vec![a_id, d_id]);
        }

        #[test]
        fn merge_export_preserves_playlist_update_order() {
            let refreshed = vec![
                make_refreshed("Track A", LOC_A),
                make_refreshed("Track B", LOC_B),
                make_refreshed("Track C", LOC_C),
            ];
            let lib = merge_export(
                None,
                refreshed,
                &[
                    pl("First", &[LOC_A]),
                    pl("Second", &[LOC_B]),
                    pl("Third", &[LOC_C]),
                ],
            );
            let names: Vec<&str> = lib.playlists.iter().map(|p| p.name.as_str()).collect();
            assert_eq!(names, vec!["First", "Second", "Third"]);
        }

        #[test]
        fn merge_export_skips_empty_playlist_update_alongside_real_ones() {
            let refreshed = vec![make_refreshed("Track A", LOC_A)];
            let lib = merge_export(None, refreshed, &[pl("", &[]), pl("Real", &[LOC_A])]);
            assert_eq!(lib.playlists.len(), 1);
            assert_eq!(lib.playlists[0].name, "Real");
        }

        // --- plan_export tests ---

        #[test]
        fn plan_export_skips_when_location_and_file_exist() {
            let path = PathBuf::from("/music/a.aiff");
            let loc = path_to_file_uri(&path);
            let existing = make_library(
                vec![{
                    let mut t = make_track(1, &loc);
                    t.location = loc.clone();
                    t
                }],
                vec![],
            );
            let desired = vec![DesiredTrack {
                dest_path: path.clone(),
                source_id: "id1".to_string(),
            }];
            let plan = plan_export(Some(&existing), &desired, |_| true);
            assert_eq!(plan.to_skip.len(), 1);
            assert!(plan.to_download.is_empty());
        }

        #[test]
        fn plan_export_redownloads_when_file_missing_but_xml_has_location() {
            let path = PathBuf::from("/music/a.aiff");
            let loc = path_to_file_uri(&path);
            let existing = make_library(
                vec![{
                    let mut t = make_track(1, &loc);
                    t.location = loc.clone();
                    t
                }],
                vec![],
            );
            let desired = vec![DesiredTrack {
                dest_path: path.clone(),
                source_id: "id1".to_string(),
            }];
            // disk_check returns false — file not on disk.
            let plan = plan_export(Some(&existing), &desired, |_| false);
            assert!(plan.to_skip.is_empty());
            assert_eq!(plan.to_download.len(), 1);
        }

        #[test]
        fn plan_export_downloads_new_track() {
            let path = PathBuf::from("/music/new.aiff");
            let desired = vec![DesiredTrack {
                dest_path: path.clone(),
                source_id: "id1".to_string(),
            }];
            let plan = plan_export(None, &desired, |_| false);
            assert!(plan.to_skip.is_empty());
            assert_eq!(plan.to_download.len(), 1);
            assert_eq!(plan.to_download[0].source_id, "id1");
        }

        #[test]
        fn plan_export_flags_dest_path_collision() {
            let path = PathBuf::from("/music/a.aiff");
            let desired = vec![
                DesiredTrack {
                    dest_path: path.clone(),
                    source_id: "id1".to_string(),
                },
                DesiredTrack {
                    dest_path: path.clone(),
                    source_id: "id2".to_string(),
                },
            ];
            let plan = plan_export(None, &desired, |_| false);
            assert_eq!(plan.collisions.len(), 1);
            assert_eq!(plan.collisions[0].source_ids.len(), 2);
        }

        #[test]
        fn plan_export_flags_format_extension_change() {
            // Existing XML has /x/y.aiff; desired has /x/y.wav.
            let existing_path = PathBuf::from("/music/y.aiff");
            let existing_loc = path_to_file_uri(&existing_path);
            let existing = make_library(
                vec![{
                    let mut t = make_track(1, &existing_loc);
                    t.location = existing_loc.clone();
                    t
                }],
                vec![],
            );

            let new_path = PathBuf::from("/music/y.wav");
            let desired = vec![DesiredTrack {
                dest_path: new_path.clone(),
                source_id: "id1".to_string(),
            }];
            let plan = plan_export(Some(&existing), &desired, |_| false);
            assert_eq!(plan.format_changes.len(), 1);
            assert_eq!(plan.format_changes[0].existing_location, existing_loc);
            assert_eq!(plan.format_changes[0].new_dest_path, new_path);
        }
    }
}

// =============================================================================
// Re-exports for convenient top-level use
// =============================================================================

pub use kind::ext_to_kind;
pub use merge::{
    merge_export, plan_export, DesiredTrack, DestPathCollision, ExportPlan, FormatChange,
    PlannedTrack, PlaylistUpdate, RefreshedTrack,
};
pub use parse::{parse_location, parse_xml, ParseError};
pub use path_uri::path_to_file_uri;
pub use tonality::key_to_tonality;
pub use xml::{Cues, MyTag, RekordboxLibrary, RekordboxPlaylist, RekordboxTrack};
