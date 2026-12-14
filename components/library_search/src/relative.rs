//! Relative filters (ADR-062 §3): a filter without a centre, resolved from the
//! neighbours of the playlist insertion cursor. Pure: no I/O, and no floating point
//! until [`ResolvedBpm::query`].
//!
//! Generic over the neighbour's identity (`Id`), so this crate stays ignorant of what
//! names a track (a content hash, an index): [`Dropped`] hands the caller's `Id` back.

use crate::query::{
    BpmTolerance, Dimension, KeyQuery, KeyReach, KeyTerm, KeyTerms, Micros, ResolvedBpm,
};
use music_primitives::{Bpm, Key};

/// The relative filters, each optional: a dimension that is `None` is not asked for.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Relative {
    pub bpm: Option<BpmTolerance>,
    pub key: Option<KeyReach>,
}

/// A track next to the cursor, as far as the filters care. `None` is unknown or
/// unanalysed; an unresolved neighbour hash has neither.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Neighbour<Id> {
    pub id: Id,
    pub bpm: Option<Bpm>,
    pub key: Option<Key>,
}

/// The neighbours of the cursor: none (an empty playlist), one (at the start or the
/// end), or the one before the gap and the one after it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Neighbours<Id> {
    None,
    One(Neighbour<Id>),
    Two(Neighbour<Id>, Neighbour<Id>),
}

impl<Id> Neighbours<Id> {
    fn all(&self) -> Vec<&Neighbour<Id>> {
        match self {
            Neighbours::None => vec![],
            Neighbours::One(a) => vec![a],
            Neighbours::Two(a, b) => vec![a, b],
        }
    }
}

/// Why a relative dimension does not filter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DropReason<Id> {
    /// This neighbour lacks the dimension's value (a BPM or a key).
    Missing { track: Id },
    /// No neighbours at all.
    NoReferenceTracks,
}

/// A relative dimension that could not be resolved, and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dropped<Id> {
    pub dimension: Dimension,
    pub reason: DropReason<Id>,
}

impl<Id> Dropped<Id> {
    /// The wire word for the reason: `no_bpm`, `no_key` or `no_reference_tracks`.
    pub fn reason_word(&self) -> &'static str {
        match (&self.reason, self.dimension) {
            (DropReason::Missing { .. }, Dimension::Bpm) => "no_bpm",
            (DropReason::Missing { .. }, Dimension::Key) => "no_key",
            (DropReason::NoReferenceTracks, _) => "no_reference_tracks",
        }
    }

    /// The neighbour lacking the value, if the reason names one.
    pub fn track(&self) -> Option<&Id> {
        match &self.reason {
            DropReason::Missing { track } => Some(track),
            DropReason::NoReferenceTracks => None,
        }
    }
}

/// The absolute filters a [`Relative`] resolves to. A dropped dimension is `None`
/// and does not filter.
#[derive(Debug, Clone, PartialEq)]
pub struct Resolution<Id> {
    pub bpm: Option<ResolvedBpm>,
    pub key: Option<KeyQuery>,
    pub dropped: Vec<Dropped<Id>>,
}

/// Resolve `relative` against the cursor's `neighbours`.
///
/// - BPM: two neighbours give the midpoint of their BPMs (exact, in [`Micros`]) with the
///   tolerance around it (a percent is of the midpoint); one gives that BPM with the
///   tolerance.
/// - Key: two neighbours give `All[around(a), around(b)]` (one operand when equal); one
///   gives `around(k)`.
/// - A neighbour lacking a value drops that dimension (the other neighbour alone is not
///   used), reported per neighbour. No neighbours drops every requested dimension.
pub fn resolve<Id: Clone>(relative: &Relative, neighbours: &Neighbours<Id>) -> Resolution<Id> {
    let neighbours = neighbours.all();
    let mut resolution = Resolution {
        bpm: None,
        key: None,
        dropped: vec![],
    };

    if let Some(tolerance) = &relative.bpm {
        match gather(&neighbours, Dimension::Bpm, |n| n.bpm) {
            Ok(bpms) => resolution.bpm = Some(tolerance.window(bpm_centre(&bpms))),
            Err(dropped) => resolution.dropped.extend(dropped),
        }
    }

    if let Some(reach) = &relative.key {
        match gather(&neighbours, Dimension::Key, |n| n.key) {
            Ok(keys) => resolution.key = key_query(reach, &keys),
            Err(dropped) => resolution.dropped.extend(dropped),
        }
    }

    resolution
}

/// The value of every neighbour, or why the dimension is dropped.
fn gather<Id: Clone, T>(
    neighbours: &[&Neighbour<Id>],
    dimension: Dimension,
    pick: impl Fn(&Neighbour<Id>) -> Option<T>,
) -> Result<Vec<T>, Vec<Dropped<Id>>> {
    if neighbours.is_empty() {
        return Err(vec![Dropped {
            dimension,
            reason: DropReason::NoReferenceTracks,
        }]);
    }
    let values: Vec<Option<T>> = neighbours.iter().map(|n| pick(n)).collect();
    let missing: Vec<_> = neighbours
        .iter()
        .zip(&values)
        .filter(|(_, v)| v.is_none())
        .map(|(n, _)| Dropped {
            dimension,
            reason: DropReason::Missing {
                track: n.id.clone(),
            },
        })
        .collect();
    if missing.is_empty() {
        Ok(values.into_iter().flatten().collect())
    } else {
        Err(missing)
    }
}

/// The midpoint of one or two BPMs, exact: a hundredth is 10_000 micros, so the
/// midpoint of hundredths `a` and `b` is `(a + b) * 5_000`.
fn bpm_centre(bpms: &[Bpm]) -> Micros {
    let hundredths: u64 = bpms.iter().map(|b| u64::from(b.as_hundredths())).sum();
    Micros(hundredths * 10_000 / bpms.len().max(1) as u64)
}

/// The reach around each distinct key: one term as it is, more as an `All`.
fn key_query(reach: &KeyReach, keys: &[Key]) -> Option<KeyQuery> {
    let mut terms: Vec<KeyTerm> = Vec::new();
    for key in keys {
        let term = reach.term(*key);
        if !terms.contains(&term) {
            terms.push(term);
        }
    }
    KeyTerms::from_vec(terms.clone())
        .map(KeyQuery::All)
        .or_else(|| terms.into_iter().next().map(KeyQuery::from))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parse::{parse_bpm_query, parse_key_reach, parse_relative_bpm};
    use rstest::rstest;

    type N = Neighbour<usize>;

    fn n(id: usize, bpm_h: Option<u32>, k: Option<&str>) -> N {
        Neighbour {
            id,
            bpm: bpm_h.map(|h| Bpm::try_from(h).unwrap()),
            key: k.map(|k| k.parse().unwrap()),
        }
    }

    fn two(a: N, b: N) -> Neighbours<usize> {
        Neighbours::Two(a, b)
    }

    fn rel(bpm: Option<&str>, key: Option<&str>) -> Relative {
        Relative {
            bpm: bpm.map(|s| parse_relative_bpm(s).unwrap()),
            key: key.map(|s| parse_key_reach(s).unwrap()),
        }
    }

    fn window(r: &Resolution<usize>) -> (Micros, Micros, Micros) {
        let w = r.bpm.expect("a bpm window");
        (w.centre(), w.up(), w.down())
    }

    #[rstest]
    // The ADR example: 126.00 and 127.01 with +-5 -> 126.505 +-5.
    #[case(12600, 12701, "+-5", 126_505_000, 5_000_000, 5_000_000)]
    // Odd hundredths stay exact: 126.01 and 127.00 -> 126.505.
    #[case(12601, 12700, "+-5", 126_505_000, 5_000_000, 5_000_000)]
    #[case(12800, 12800, "+-5", 128_000_000, 5_000_000, 5_000_000)]
    #[case(12600, 13000, "+3", 128_000_000, 3_000_000, 0)]
    #[case(12600, 13000, "-3", 128_000_000, 0, 3_000_000)]
    // A percent is of the midpoint: 2% of 130 = 2.6.
    #[case(12000, 14000, "+-2%", 130_000_000, 2_600_000, 2_600_000)]
    // ... of an odd-hundredths midpoint: 2% of 126.505 = 2.5301.
    #[case(12600, 12701, "+-2%", 126_505_000, 2_530_100, 2_530_100)]
    fn two_neighbours_bpm_is_the_midpoint_with_tolerance(
        #[case] a: u32,
        #[case] b: u32,
        #[case] tol: &str,
        #[case] centre: u64,
        #[case] up: u64,
        #[case] down: u64,
    ) {
        let r = resolve(
            &rel(Some(tol), None),
            &two(n(0, Some(a), None), n(1, Some(b), None)),
        );
        assert_eq!(window(&r), (Micros(centre), Micros(up), Micros(down)));
        assert_eq!(r.key, None);
        assert!(r.dropped.is_empty());
    }

    #[rstest]
    #[case("+-5", 5_000_000, 5_000_000)]
    #[case("+3", 3_000_000, 0)]
    #[case("-3", 0, 3_000_000)]
    #[case("+-2%", 2_560_000, 2_560_000)]
    #[case("+2%", 2_560_000, 0)]
    #[case("-2%", 0, 2_560_000)]
    fn one_neighbour_bpm_is_that_bpm_with_tolerance(
        #[case] tol: &str,
        #[case] up: u64,
        #[case] down: u64,
    ) {
        let r = resolve(
            &rel(Some(tol), None),
            &Neighbours::One(n(0, Some(12800), None)),
        );
        assert_eq!(window(&r), (Micros(128_000_000), Micros(up), Micros(down)));
        assert!(r.dropped.is_empty());
    }

    #[rstest]
    #[case("+-5", "128+-5")]
    #[case("+3", "128+3")]
    #[case("-3", "128-3")]
    #[case("+-0", "128+-0")]
    fn resolved_bpm_displays_in_the_numeric_grammar(#[case] tol: &str, #[case] shown: &str) {
        let r = resolve(
            &rel(Some(tol), None),
            &Neighbours::One(n(0, Some(12800), None)),
        );
        let w = r.bpm.unwrap();
        assert_eq!(w.to_string(), shown);
        assert_eq!(parse_bpm_query(shown).unwrap(), w.query());
    }

    #[rstest]
    #[case(12600, 12701, "+-5")]
    #[case(12601, 12700, "+-2%")]
    #[case(12000, 14000, "+3")]
    #[case(9999, 2000, "-2.5%")]
    fn resolved_bpm_display_parses_back_to_the_same_query(
        #[case] a: u32,
        #[case] b: u32,
        #[case] tol: &str,
    ) {
        let r = resolve(
            &rel(Some(tol), None),
            &two(n(0, Some(a), None), n(1, Some(b), None)),
        );
        let w = r.bpm.unwrap();
        assert_eq!(parse_bpm_query(&w.to_string()).unwrap(), w.query());
    }

    #[test]
    fn two_neighbours_key_must_mix_with_both() {
        let r = resolve(
            &rel(None, Some("+-1")),
            &two(n(0, None, Some("8A")), n(1, None, Some("3B"))),
        );
        assert_eq!(r.key, Some("8A+-1&3B+-1".parse().unwrap()));
        assert_eq!(r.bpm, None);
    }

    #[test]
    fn equal_keys_reduce_to_one_operand() {
        let r = resolve(
            &rel(None, Some("+-1,+7")),
            &two(n(0, None, Some("8A")), n(1, None, Some("8A"))),
        );
        assert_eq!(r.key, Some("8A+-1,+7".parse().unwrap()));
    }

    #[test]
    fn a_jump_only_reach_resolves_to_the_key_and_the_jump() {
        // Steps off with the power jump: what the sheet writes as `+-0,+7`.
        let r = resolve(
            &rel(None, Some("+-0,+7")),
            &Neighbours::One(n(0, None, Some("8A"))),
        );
        assert_eq!(r.key, Some("8A,+7".parse().unwrap()));
        assert_eq!(r.key.unwrap().to_string(), "8A,+7");
    }

    #[test]
    fn one_neighbour_key_is_around_that_key() {
        let r = resolve(
            &rel(None, Some("+-2d")),
            &Neighbours::One(n(0, None, Some("5B"))),
        );
        assert_eq!(r.key, Some("5B+-2d".parse().unwrap()));
    }

    #[test]
    fn resolved_all_matches_what_both_neighbours_mix_with() {
        let r = resolve(
            &rel(None, Some("+-1")),
            &two(n(0, None, Some("8A")), n(1, None, Some("10A"))),
        );
        let q = r.key.unwrap();
        assert!(q.matches("9A".parse().unwrap()));
        assert!(!q.matches("8A".parse().unwrap()));
    }

    #[test]
    fn no_neighbours_drops_every_requested_dimension() {
        let r = resolve(&rel(Some("+-5"), Some("+-1")), &Neighbours::<usize>::None);
        assert_eq!((r.bpm, r.key), (None, None));
        assert_eq!(
            r.dropped,
            vec![
                Dropped {
                    dimension: Dimension::Bpm,
                    reason: DropReason::NoReferenceTracks
                },
                Dropped {
                    dimension: Dimension::Key,
                    reason: DropReason::NoReferenceTracks
                },
            ]
        );
        assert!(r.dropped.iter().all(|d| d.track().is_none()));
    }

    #[test]
    fn an_unrequested_dimension_is_neither_resolved_nor_dropped() {
        let r = resolve(&rel(None, None), &Neighbours::<usize>::None);
        assert_eq!((r.bpm, r.key, r.dropped.len()), (None, None, 0));
    }

    fn missing(dimension: Dimension, tracks: &[usize]) -> Vec<Dropped<usize>> {
        tracks
            .iter()
            .map(|&track| Dropped {
                dimension,
                reason: DropReason::Missing { track },
            })
            .collect()
    }

    #[rstest]
    #[case(two(n(7, None, Some("8A")), n(8, Some(12800), Some("9A"))), &[7])]
    #[case(two(n(7, Some(12800), Some("8A")), n(8, None, Some("9A"))), &[8])]
    #[case(two(n(7, None, None), n(8, None, None)), &[7, 8])]
    #[case(Neighbours::One(n(7, None, Some("8A"))), &[7])]
    fn a_neighbour_without_bpm_drops_bpm_and_names_it(
        #[case] neighbours: Neighbours<usize>,
        #[case] tracks: &[usize],
    ) {
        let r = resolve(&rel(Some("+-5"), None), &neighbours);
        assert_eq!(r.bpm, None);
        assert_eq!(r.dropped, missing(Dimension::Bpm, tracks));
        assert!(r.dropped.iter().all(|d| d.reason_word() == "no_bpm"));
    }

    #[rstest]
    #[case(two(n(7, Some(12800), None), n(8, Some(12800), Some("9A"))), &[7])]
    #[case(two(n(7, Some(12800), Some("8A")), n(8, Some(12800), None)), &[8])]
    #[case(Neighbours::One(n(7, Some(12800), None)), &[7])]
    fn a_neighbour_without_key_drops_key_and_names_it(
        #[case] neighbours: Neighbours<usize>,
        #[case] tracks: &[usize],
    ) {
        let r = resolve(&rel(None, Some("+-1")), &neighbours);
        assert_eq!(r.key, None);
        assert_eq!(r.dropped, missing(Dimension::Key, tracks));
        assert!(r.dropped.iter().all(|d| d.reason_word() == "no_key"));
    }

    #[test]
    fn a_dropped_dimension_leaves_the_other_resolved() {
        let r = resolve(
            &rel(Some("+-5"), Some("+-1")),
            &two(n(0, Some(12800), None), n(1, Some(12800), Some("9A"))),
        );
        assert_eq!(window(&r).0, Micros(128_000_000));
        assert_eq!(r.key, None);
        assert_eq!(r.dropped.len(), 1);
    }

    #[test]
    fn wire_words() {
        assert_eq!(serde_json::to_string(&Dimension::Bpm).unwrap(), "\"bpm\"");
        assert_eq!(serde_json::to_string(&Dimension::Key).unwrap(), "\"key\"");
        let word = |dimension, reason| Dropped::<usize> { dimension, reason }.reason_word();
        let lacking = DropReason::Missing { track: 3 };
        assert_eq!(word(Dimension::Bpm, lacking.clone()), "no_bpm");
        assert_eq!(word(Dimension::Key, lacking), "no_key");
        assert_eq!(
            word(Dimension::Key, DropReason::NoReferenceTracks),
            "no_reference_tracks"
        );
    }
}
