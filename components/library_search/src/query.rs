use chrono::NaiveDate;
use music_facts::Mark;
use music_primitives::{Key, TrackRole};
use serde::{Deserialize, Serialize};
use std::fmt;

/// Search query for tracks. Implicit AND across all non-None fields.
///
/// An unknown field is an error, so a filter added later fails loudly on a node that
/// predates it, instead of being ignored and answering unfiltered.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct TrackQuery {
    /// Searches all text fields (title, artist, album, label, genre) — OR across fields.
    pub any_text: Option<StringQuery>,
    pub artist: Option<StringQuery>,
    pub title: Option<StringQuery>,
    pub album: Option<StringQuery>,
    pub label: Option<StringQuery>,
    /// MainGenre field
    pub genre: Option<StringQuery>,
    /// StyleDescriptor field — matches if any descriptor matches
    pub style: Option<StringQuery>,
    pub bpm: Option<NumericQuery>,
    pub key: Option<KeyQuery>,
    pub duration: Option<DurationQuery>,
    pub year: Option<NumericQuery>,
    /// e.g. "bandcamp", "beatport", "upload"
    pub source: Option<String>,
    pub started: Option<DateQuery>,
    pub stopped: Option<DateQuery>,
    pub added: Option<DateQuery>,
    /// DJ curation role (Opener, BuildUp, Peak, Banger, CoolDown, Closer, Filler).
    /// Exact match; accepts the same string forms as `TrackRole::from_str`.
    #[serde(default)]
    pub role: Option<TrackRole>,
    /// Energy level query using the same numeric syntax as bpm/year (1..=10).
    /// e.g. `7`, `5..8`, `7+-2`
    #[serde(default)]
    pub energy: Option<NumericQuery>,
    /// Only tracks carrying this mark live (ADR-016). Absent on the wire from clients
    /// that predate it.
    #[serde(default)]
    pub mark: Option<Mark>,
    /// Only tracks that are unanalysed: without a beat grid. The one definition of
    /// "unanalysed" (`rekordbox export --unanalysed` and the console filter use it);
    /// such a track is one rekordbox has yet to analyse for key and grid. Not sent
    /// when false, so a node that predates it still accepts the query.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unanalysed: bool,
    /// When true, invert the match — return tracks that do NOT match the other filters.
    #[serde(default)]
    pub not: bool,
}

impl TrackQuery {
    /// Returns true if no filter fields are set (the query would match everything).
    pub fn is_empty(&self) -> bool {
        self.any_text.is_none()
            && self.artist.is_none()
            && self.title.is_none()
            && self.album.is_none()
            && self.label.is_none()
            && self.genre.is_none()
            && self.style.is_none()
            && self.bpm.is_none()
            && self.key.is_none()
            && self.duration.is_none()
            && self.year.is_none()
            && self.source.is_none()
            && self.started.is_none()
            && self.stopped.is_none()
            && self.added.is_none()
            && self.role.is_none()
            && self.energy.is_none()
            && self.mark.is_none()
            && !self.unanalysed
    }
}

/// String field matching — parsed from a CLI argument.
///
/// Detection rules in `parse_string_query`:
/// 1. Starts and ends with `/` → `Regex` (slashes stripped)
/// 2. No spaces AND 2+ uppercase letters → `Initialism`
///    (CamelCase like "CarbBased" and all-caps like "CBL" alike)
/// 3. Otherwise → `Contains`
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum StringQuery {
    /// All words present in the field, any order (case-insensitive).
    Contains(String),
    /// CamelCase initialism: each segment is a prefix of successive words.
    /// e.g. "CarbBased" matches "Carbon Based Lifeforms".
    Initialism(String),
    /// Regex pattern (without surrounding slashes).
    Regex(String),
}

/// Numeric field matching (BPM, Year; f32 covers both).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum NumericQuery {
    Exact(f32),
    /// `"125..130"` → \[125, 130\] inclusive
    Range(f32, f32),
    /// `"128+-2"` → up: 2, down: 2 → \[126, 130\]
    /// `"128+2"`  → up: 2, down: 0 → \[128, 130\]
    /// `"128-2"`  → up: 0, down: 2 → \[126, 128\]
    Tolerance {
        value: f32,
        up: f32,
        down: f32,
    },
}

/// A numeric query whose every bound is a valid energy level (1-10): only
/// `parse_energy_query` makes one. `TrackQuery.energy` carries the inner query.
#[derive(Debug, Clone)]
pub struct EnergyQuery(pub NumericQuery);

/// A BPM query: the numeric formats, plus a percent tolerance (`128+-2%`, `128+2%`,
/// `128-2%`). `TrackQuery.bpm` carries the inner query: a percent is resolved against its
/// centre when parsed, so the wire form is an absolute `Tolerance`.
#[derive(Debug, Clone, PartialEq)]
pub struct BpmQuery(pub NumericQuery);

/// A fixed-point number in millionths: exact decimal arithmetic for tolerances, with no
/// floating point until the final [`NumericQuery`] bound.
///
/// A stand-in until the micro-BPM ADR (ADR-059) defines `Bpm`'s fixed-point type; merge
/// into that type then, rather than duplicating it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Micros(pub u64);

/// What a [`BpmTolerance`] amount is measured in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToleranceUnit {
    /// Beats per minute.
    Bpm,
    /// Percent of the centre.
    Percent,
}

/// Which way a [`BpmTolerance`] reaches from its centre.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToleranceDirection {
    Both,
    Up,
    Down,
}

/// A BPM tolerance: `amount` in `unit`, reaching in `direction` (`±2%` is
/// `{ 2, Percent, Both }`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BpmTolerance {
    pub amount: Micros,
    pub unit: ToleranceUnit,
    pub direction: ToleranceDirection,
}

impl fmt::Display for Micros {
    /// Plain decimal, trailing zeros trimmed (`128`, `126.505`): what `parse_micros` reads.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (whole, frac) = (self.0 / 1_000_000, self.0 % 1_000_000);
        write!(f, "{whole}")?;
        if frac > 0 {
            write!(f, ".{}", format!("{frac:06}").trim_end_matches('0'))?;
        }
        Ok(())
    }
}

/// Which relative dimension a resolution is about; on the wire `"bpm"` or `"key"`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Dimension {
    Bpm,
    Key,
}

/// A BPM window in exact fixed point: `centre` with `up` and `down` reaches. The
/// floating point of [`NumericQuery`] is reached only through [`ResolvedBpm::query`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResolvedBpm {
    centre: Micros,
    up: Micros,
    down: Micros,
}

impl ResolvedBpm {
    pub fn centre(&self) -> Micros {
        self.centre
    }

    pub fn up(&self) -> Micros {
        self.up
    }

    pub fn down(&self) -> Micros {
        self.down
    }

    /// The absolute query, converting to `f32` only here.
    pub fn query(&self) -> BpmQuery {
        let bound = |m: Micros| (m.0 as f64 / 1_000_000.0) as f32;
        BpmQuery(NumericQuery::Tolerance {
            value: bound(self.centre),
            up: bound(self.up),
            down: bound(self.down),
        })
    }
}

impl fmt::Display for ResolvedBpm {
    /// The forms `parse_numeric_query` reads: `126.505+-5`, `128+3`, `128-3`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self { centre, up, down } = self;
        match (up.0, down.0) {
            (u, d) if u == d => write!(f, "{centre}+-{up}"),
            (u, 0) if u > 0 => write!(f, "{centre}+{up}"),
            // `window` only makes these three shapes.
            _ => write!(f, "{centre}-{down}"),
        }
    }
}

impl BpmTolerance {
    /// How far the tolerance reaches `(up, down)` from `centre`. A percent is of the
    /// centre in whole micro-units (128 ±2% reaches 2.56), rounded down.
    pub fn reach(&self, centre: Micros) -> (Micros, Micros) {
        let reach = match self.unit {
            ToleranceUnit::Bpm => self.amount,
            ToleranceUnit::Percent => {
                Micros((u128::from(centre.0) * u128::from(self.amount.0) / 100_000_000) as u64)
            }
        };
        match self.direction {
            ToleranceDirection::Both => (reach, reach),
            ToleranceDirection::Up => (reach, Micros(0)),
            ToleranceDirection::Down => (Micros(0), reach),
        }
    }

    /// The exact window around `centre`.
    pub fn window(&self, centre: Micros) -> ResolvedBpm {
        let (up, down) = self.reach(centre);
        ResolvedBpm { centre, up, down }
    }

    /// The absolute [`NumericQuery::Tolerance`] around `centre`.
    pub fn around(&self, centre: Micros) -> NumericQuery {
        self.window(centre).query().0
    }
}

impl fmt::Display for BpmTolerance {
    /// The centreless form (`+-5`, `+2%`, `-2.5`) that `parse_relative_bpm` reads back.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let op = match self.direction {
            ToleranceDirection::Both => "+-",
            ToleranceDirection::Up => "+",
            ToleranceDirection::Down => "-",
        };
        write!(f, "{op}{}", self.amount)?;
        if self.unit == ToleranceUnit::Percent {
            f.write_str("%")?;
        }
        Ok(())
    }
}

/// Duration matching with precision semantics.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum DurationQuery {
    /// `"7m15s"` → exact 435 seconds
    Exact(u32),
    /// `">7m"` → >= 420 seconds
    AtLeast(u32),
    /// `"<7m"` → < 420 seconds
    AtMost(u32),
    /// `"6m30s..7m30s"` → \[390, 450\]
    Range(u32, u32),
    /// `"7m"` → \[420, 480\) — named-unit precision bucket
    WithPrecision(u32, DurationUnit),
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub enum DurationUnit {
    Hours,
    Minutes,
    Seconds,
}

/// Musical key matching on the Camelot wheel. Any notation `Key` parses is accepted.
///
/// `+` goes clockwise round the wheel (a fifth up per step), `-` counter-clockwise.
/// The [`Shape`] says which keys within the reach count; `jumps` add exact moves.
///
/// On the wire a query is its string form (`"8A+-2"`), the same text the CLI accepts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(into = "String", try_from = "String")]
pub enum KeyQuery {
    /// `centre` and how far from it to reach (see [`KeyReach`]).
    Steps { centre: Key, reach: KeyReach },
    /// `"6A..10B"`: numbers run clockwise from `from` to `to` (inclusive, wrapping);
    /// letters are the set {from's, to's}.
    Span { from: Key, to: Key },
    /// `"8A+-1&9A+-1"`: a key matches when every term does.
    All(KeyTerms),
}

/// One operand of an `&`: a `Steps` or a `Span`, never an `All`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyTerm {
    Steps { centre: Key, reach: KeyReach },
    Span { from: Key, to: Key },
}

impl KeyTerm {
    pub fn matches(&self, key: Key) -> bool {
        match self {
            KeyTerm::Steps { centre, reach } => steps_match(*centre, reach, key),
            KeyTerm::Span { from, to } => span_match(*from, *to, key),
        }
    }
}

impl From<KeyTerm> for KeyQuery {
    fn from(term: KeyTerm) -> KeyQuery {
        match term {
            KeyTerm::Steps { centre, reach } => KeyQuery::Steps { centre, reach },
            KeyTerm::Span { from, to } => KeyQuery::Span { from, to },
        }
    }
}

impl TryFrom<KeyQuery> for KeyTerm {
    /// An `All` is not a term; it comes back unchanged.
    type Error = KeyQuery;

    fn try_from(query: KeyQuery) -> Result<KeyTerm, KeyQuery> {
        match query {
            KeyQuery::Steps { centre, reach } => Ok(KeyTerm::Steps { centre, reach }),
            KeyQuery::Span { from, to } => Ok(KeyTerm::Span { from, to }),
            all @ KeyQuery::All(_) => Err(all),
        }
    }
}

impl fmt::Display for KeyTerm {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            KeyTerm::Steps { centre, reach } => fmt_steps(f, *centre, reach),
            KeyTerm::Span { from, to } => fmt_span(f, *from, *to),
        }
    }
}

/// The terms of a [`KeyQuery::All`]: at least two, by construction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyTerms(Vec<KeyTerm>);

impl KeyTerms {
    pub fn new(first: KeyTerm, second: KeyTerm, rest: impl IntoIterator<Item = KeyTerm>) -> Self {
        KeyTerms([first, second].into_iter().chain(rest).collect())
    }

    /// From a list: `None` unless it holds at least two terms.
    pub fn from_vec(terms: Vec<KeyTerm>) -> Option<Self> {
        (terms.len() >= 2).then_some(KeyTerms(terms))
    }

    pub fn as_slice(&self) -> &[KeyTerm] {
        &self.0
    }
}

/// How far from a centre a [`KeyQuery::Steps`] reaches: the steps, their shape, and
/// exact `jumps` (wheel steps from the centre, `,+7`, keeping the letter, as a union).
///
/// A reach without a centre is a relative key filter; [`KeyReach::around`] gives it one.
/// Text form: the query text after the centre (`+-2d,+7`; an exact reach is `+-0`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyReach {
    pub reach: Reach,
    pub shape: Shape,
    pub jumps: Vec<i8>,
}

impl KeyReach {
    /// The one way to give a reach a centre.
    pub fn around(&self, centre: Key) -> KeyQuery {
        self.term(centre).into()
    }

    /// [`KeyReach::around`], as an operand of an `&`.
    pub fn term(&self, centre: Key) -> KeyTerm {
        KeyTerm::Steps {
            centre,
            reach: self.clone(),
        }
    }

    /// The text after a centre: empty for the exact key, else as [`Display`](fmt::Display).
    fn after_centre(&self) -> String {
        if self.reach == Reach::Both(0) {
            self.jumps.iter().map(|j| format!(",{j:+}")).collect()
        } else {
            self.to_string()
        }
    }
}

impl fmt::Display for KeyReach {
    /// Canonical form that parses back to an equal reach.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let d = if self.shape == Shape::AnyPath {
            "d"
        } else {
            ""
        };
        match self.reach {
            Reach::Both(n) => write!(f, "+-{n}{d}")?,
            Reach::Up(n) => write!(f, "+{n}{d}")?,
            Reach::Down(n) => write!(f, "-{n}{d}")?,
        }
        self.jumps.iter().try_for_each(|j| write!(f, ",{j:+}"))
    }
}

/// How many wheel steps a `KeyQuery::Steps` reaches from its centre.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reach {
    /// `"8A+-2"`: 2 steps either way. `Both(0)` is the exact key, written `"8A"`.
    Both(u8),
    /// `"8A+2"`: 2 steps clockwise (a fifth up per step).
    Up(u8),
    /// `"8A-1"`: 1 step counter-clockwise.
    Down(u8),
}

/// Which keys inside the reach count.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shape {
    /// The default, a T: the steps round the wheel in the centre's letter, or exactly
    /// the relative switch (8A <-> 8B), never both. `"8A+-2"` is 6A 7A 8A 9A 10A 8B.
    Straight,
    /// `"8A+-2d"`: distance only, any path. A wheel step costs 1 and so does an A/B
    /// switch, so it adds the diagonals (7B, 9B) to Straight.
    AnyPath,
}

impl Reach {
    /// Steps reachable (clockwise, counter-clockwise).
    fn up_down(self) -> (u8, u8) {
        match self {
            Reach::Both(n) => (n, n),
            Reach::Up(n) => (n, 0),
            Reach::Down(n) => (0, n),
        }
    }
}

impl KeyQuery {
    /// Whether `key` satisfies the query.
    pub fn matches(&self, key: Key) -> bool {
        match self {
            KeyQuery::All(terms) => terms.as_slice().iter().all(|t| t.matches(key)),
            KeyQuery::Steps { centre, reach } => steps_match(*centre, reach, key),
            KeyQuery::Span { from, to } => span_match(*from, *to, key),
        }
    }
}

fn steps_match(centre: Key, reach: &KeyReach, key: Key) -> bool {
    let KeyReach {
        reach,
        shape,
        jumps,
    } = reach;
    let (up, down) = reach.up_down();
    let cw = key.camelot_steps_from(centre);
    let ccw = centre.camelot_steps_from(key);
    let switch = u8::from(key.mode_differs(centre));
    let in_reach = match shape {
        Shape::AnyPath => cw + switch <= up || ccw + switch <= down,
        // Round the wheel in one letter, or the relative alone (cost 1).
        Shape::Straight => {
            if switch == 1 {
                cw == 0 && (up >= 1 || down >= 1)
            } else {
                cw <= up || ccw <= down
            }
        }
    };
    in_reach
        || (!key.mode_differs(centre)
            && jumps
                .iter()
                .any(|&j| i16::from(cw) == i16::from(j).rem_euclid(12)))
}

fn span_match(from: Key, to: Key, key: Key) -> bool {
    key.camelot_steps_from(from) <= to.camelot_steps_from(from)
        && (key.mode() == from.mode() || key.mode() == to.mode())
}

fn fmt_steps(f: &mut fmt::Formatter<'_>, centre: Key, reach: &KeyReach) -> fmt::Result {
    write!(f, "{}{}", centre.to_camelot(), reach.after_centre())
}

fn fmt_span(f: &mut fmt::Formatter<'_>, from: Key, to: Key) -> fmt::Result {
    write!(f, "{}..{}", from.to_camelot(), to.to_camelot())
}

impl fmt::Display for KeyQuery {
    /// Canonical form that parses back to an equal query.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            KeyQuery::Steps { centre, reach } => fmt_steps(f, *centre, reach),
            KeyQuery::Span { from, to } => fmt_span(f, *from, *to),
            KeyQuery::All(terms) => {
                for (i, t) in terms.as_slice().iter().enumerate() {
                    if i > 0 {
                        f.write_str("&")?;
                    }
                    write!(f, "{t}")?;
                }
                Ok(())
            }
        }
    }
}

impl From<KeyQuery> for String {
    fn from(query: KeyQuery) -> String {
        query.to_string()
    }
}

/// Date precision used in started/stopped date queries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DatePrecision {
    /// Only the year is significant.
    Year,
    /// Year + month.
    YearMonth,
    /// Year + month + day (exact).
    YearMonthDay,
}

/// Date matching for track events (started/stopped).
///
/// `NA` matches tracks that have never been started/stopped.
/// Bare date tokens are stored as `Range(date, prec, date, prec)` and the evaluator
/// expands them to [start-of-period, end-of-period] using the precision.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum DateQuery {
    /// Track has never been started/stopped (field is `None`)
    NA,
    /// `>2026-02` — strictly after the end of the given period
    After(NaiveDate, DatePrecision),
    /// `<2026-02` — strictly before the start of the given period
    Before(NaiveDate, DatePrecision),
    /// `2026-01..2026-06` — within [start-of-lo, end-of-hi]
    Range(NaiveDate, DatePrecision, NaiveDate, DatePrecision),
}
