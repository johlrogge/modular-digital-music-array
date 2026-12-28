//! A recording's parts as one clock (ADR-065 §2): where a global position falls, and back.
//!
//! Pure: the lengths are the library's (`RecordingInfo::playable`), so the browser's twin
//! (`lengthsOf`/`globalPosition` in `gaplessChain.js`) and this agree on every join.

use library_ipc_client::PlayablePlan;

/// The lengths of a recording's parts, in chain order. Never empty, and no part is 0 ms long:
/// `RecordingInfo::playable` is the one place that rule is kept.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PartPlan {
    durations: Vec<u64>,
}

impl PartPlan {
    /// The clock of a recording that can be heard.
    pub fn new(playable: &PlayablePlan) -> Self {
        Self {
            durations: playable.parts.iter().map(|p| p.duration_ms).collect(),
        }
    }

    /// How many parts there are.
    pub fn parts(&self) -> usize {
        self.durations.len()
    }

    /// The length of the whole recording.
    pub fn total(&self) -> u64 {
        self.durations.iter().sum()
    }

    /// Where `part` starts on the global clock.
    fn start_of(&self, part: usize) -> u64 {
        self.durations[..part].iter().sum()
    }

    /// The global position of `offset` into `part`. An offset past the part's end (its file
    /// may run a few ms longer than the library says) is its end, which is where the next part
    /// starts: the clock never runs backwards at a join.
    pub fn global(&self, part: usize, offset: u64) -> u64 {
        self.start_of(part) + offset.min(self.durations[part])
    }

    /// The part a global position falls in, and how far into it. A join belongs to the part
    /// that starts there; a position at or past the end is the end of the last part.
    pub fn locate(&self, global: u64) -> (usize, u64) {
        let mut start = 0;
        for (part, duration) in self.durations.iter().enumerate() {
            if global < start + duration {
                return (part, global - start);
            }
            start += duration;
        }
        let last = self.parts() - 1;
        (last, self.durations[last])
    }

    /// The part to preload while `part` plays; `None` after the last.
    pub fn next(&self, part: usize) -> Option<usize> {
        (part + 1 < self.parts()).then_some(part + 1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    use library_ipc_client::{CanonicalHash, ContentHash, PlayablePart, StoredAs};

    /// The clock of parts of these lengths.
    fn plan(durations: &[u64]) -> PartPlan {
        let take = CanonicalHash::try_from(ContentHash::new(format!("sha256:{}", "ab".repeat(32))))
            .unwrap();
        PartPlan::new(&PlayablePlan {
            id: "1b2c3d4e-5f60-4718-8293-a4b5c6d7e8f9".parse().unwrap(),
            parts: durations
                .iter()
                .map(|&duration_ms| PlayablePart {
                    take: take.clone(),
                    stored: StoredAs::Flac,
                    duration_ms,
                })
                .collect(),
        })
    }

    /// 1 s, 2.5 s and 0.5 s: joins at 1000 and 3500, the end at 4000.
    fn three() -> PartPlan {
        plan(&[1_000, 2_500, 500])
    }

    #[test]
    fn the_plan_has_the_parts_of_the_recording_and_their_sum() {
        assert_eq!(three().parts(), 3);
        assert_eq!(three().total(), 4_000);
    }

    #[test]
    fn a_position_inside_a_part_is_found_in_it() {
        let plan = three();
        assert_eq!(plan.locate(0), (0, 0));
        assert_eq!(plan.locate(999), (0, 999));
        assert_eq!(plan.locate(1_001), (1, 1));
        assert_eq!(plan.locate(3_499), (1, 2_499));
        assert_eq!(plan.locate(3_700), (2, 200));
    }

    #[test]
    fn a_join_belongs_to_the_part_that_starts_there() {
        let plan = three();
        assert_eq!(plan.locate(1_000), (1, 0));
        assert_eq!(plan.locate(3_500), (2, 0));
    }

    #[test]
    fn the_last_millisecond_is_in_the_last_part_and_the_end_is_its_end() {
        let plan = three();
        assert_eq!(plan.locate(3_999), (2, 499));
        assert_eq!(plan.locate(4_000), (2, 500));
        assert_eq!(plan.locate(9_999_999), (2, 500));
    }

    #[test]
    fn a_global_position_is_the_parts_start_plus_the_offset() {
        let plan = three();
        assert_eq!(plan.global(0, 0), 0);
        assert_eq!(plan.global(0, 999), 999);
        assert_eq!(plan.global(1, 0), 1_000);
        assert_eq!(plan.global(2, 499), 3_999);
        assert_eq!(plan.global(2, 500), 4_000);
    }

    #[test]
    fn the_clock_never_runs_backwards_at_a_join() {
        let plan = three();
        // Part 0's file runs 20 ms past what the library says: its end is where part 1 starts.
        assert_eq!(plan.global(0, 1_020), plan.global(1, 0));
        assert_eq!(plan.global(2, 900), plan.total());
    }

    #[test]
    fn locate_and_global_are_each_others_inverse_inside_the_recording() {
        let plan = three();
        for global in [0, 1, 999, 1_000, 1_001, 2_000, 3_499, 3_500, 3_999] {
            let (part, offset) = plan.locate(global);
            assert_eq!(plan.global(part, offset), global, "{global}");
        }
    }

    #[test]
    fn the_next_part_follows_until_the_last() {
        let plan = three();
        assert_eq!(plan.next(0), Some(1));
        assert_eq!(plan.next(1), Some(2));
        assert_eq!(plan.next(2), None);
        let one = self::plan(&[1_000]);
        assert_eq!(one.next(0), None);
        assert_eq!(one.locate(1_000), (0, 1_000));
    }
}
