//! When a stream has lost its device (design §6): the stream says so, or it stops delivering.

use pipewire::stream::StreamState;
use std::time::{Duration, Instant};

/// How long the callbacks may stay silent before the device is taken to be gone.
pub const STALL_AFTER: Duration = Duration::from_secs(2);

/// How often the stall is looked for.
pub const WATCH_EVERY: Duration = Duration::from_millis(500);

/// Counts the time since the buffers last came. The clock is given, not read, so it is tested
/// without waiting.
#[derive(Debug)]
pub struct StallWatch {
    callbacks: u64,
    since: Instant,
}

impl StallWatch {
    /// Start watching at `now`, when the stream began to run.
    pub fn new(now: Instant) -> Self {
        Self {
            callbacks: 0,
            since: now,
        }
    }

    /// Whether the buffers have been silent for `STALL_AFTER` as of `now`, given the number
    /// received so far.
    pub fn stalled(&mut self, now: Instant, callbacks: u64) -> bool {
        if callbacks != self.callbacks {
            self.callbacks = callbacks;
            self.since = now;
            return false;
        }
        now.saturating_duration_since(self.since) >= STALL_AFTER
    }
}

/// Whether a change of the stream's state is the device being lost: an error, or a stream that
/// was connected and no longer is (the stream does not reconnect, `node.dont-reconnect`).
pub fn is_loss(old: &StreamState, new: &StreamState) -> bool {
    match new {
        StreamState::Error(_) => true,
        StreamState::Unconnected => !matches!(old, StreamState::Unconnected),
        StreamState::Connecting | StreamState::Paused | StreamState::Streaming => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buffers_that_keep_coming_never_stall() {
        let t0 = Instant::now();
        let mut watch = StallWatch::new(t0);
        for second in 1..=10u64 {
            let now = t0 + Duration::from_secs(second);
            assert!(!watch.stalled(now, second * 100));
        }
    }

    #[test]
    fn two_seconds_without_a_buffer_is_a_stall_and_one_and_a_half_is_not() {
        let t0 = Instant::now();
        let mut watch = StallWatch::new(t0);
        assert!(!watch.stalled(t0 + Duration::from_millis(500), 5));
        // The last buffer came at 500 ms; the count has not moved since.
        assert!(!watch.stalled(t0 + Duration::from_millis(2_000), 5));
        assert!(watch.stalled(t0 + Duration::from_millis(2_500), 5));
    }

    #[test]
    fn a_stream_that_never_delivered_stalls_two_seconds_after_it_started() {
        let t0 = Instant::now();
        let mut watch = StallWatch::new(t0);
        assert!(!watch.stalled(t0 + Duration::from_millis(1_999), 0));
        assert!(watch.stalled(t0 + STALL_AFTER, 0));
    }

    #[test]
    fn a_buffer_after_a_silence_starts_the_count_over() {
        let t0 = Instant::now();
        let mut watch = StallWatch::new(t0);
        assert!(!watch.stalled(t0 + Duration::from_millis(1_900), 0));
        assert!(!watch.stalled(t0 + Duration::from_millis(2_400), 1));
        assert!(!watch.stalled(t0 + Duration::from_millis(4_000), 1));
        assert!(watch.stalled(t0 + Duration::from_millis(4_400), 1));
    }

    #[test]
    fn an_error_or_a_connected_stream_becoming_unconnected_is_a_loss() {
        let error = StreamState::Error("gone".into());
        assert!(is_loss(&StreamState::Streaming, &error));
        assert!(is_loss(&StreamState::Connecting, &error));
        assert!(is_loss(&StreamState::Streaming, &StreamState::Unconnected));
        assert!(is_loss(&StreamState::Paused, &StreamState::Unconnected));
    }

    #[test]
    fn the_ordinary_changes_of_a_starting_stream_are_not() {
        assert!(!is_loss(
            &StreamState::Unconnected,
            &StreamState::Unconnected
        ));
        assert!(!is_loss(
            &StreamState::Unconnected,
            &StreamState::Connecting
        ));
        assert!(!is_loss(&StreamState::Connecting, &StreamState::Paused));
        assert!(!is_loss(&StreamState::Paused, &StreamState::Streaming));
        assert!(!is_loss(&StreamState::Streaming, &StreamState::Paused));
    }
}
