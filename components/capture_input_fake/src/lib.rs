//! A capture input that is not there: the fake of the `capture-input` interface, for the dev
//! profile (#177, ADR-044). The PipeWire one has the same free functions, [`list_inputs`] and
//! [`open`], and the same [`CaptureInput`] with `clock` and `stop`.
//!
//! The fake delivers a counting pattern, and only when told to: [`CaptureInput::produce`]
//! pushes frames through the same `Producer::push` the real callback uses. There is no thread
//! and no clock, so a test decides exactly what the recorder gets and when. `produce` is the
//! fake's own; code that is to work with the real input never calls it.

use capture_protocol::{ClockVerdict, InputInfo, InputName, Offered, SampleFormat};
use capture_session::{InputError, OpenSpec, Producer, RtCounters};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

/// The name of the one input the fake has.
pub const FAKE_INPUT: &str = "fake";

/// The inputs of the node: the fake, stereo, in the formats a real interface offers.
pub fn list_inputs() -> Vec<InputInfo> {
    vec![InputInfo {
        name: InputName::new(FAKE_INPUT).expect("'fake' is a valid input name"),
        description: "Fake input (counting pattern)".to_string(),
        channels: 2,
        offered: Offered {
            rates: vec![44_100, 48_000, 96_000],
            formats: vec![
                SampleFormat::S16Le,
                SampleFormat::S24Le,
                SampleFormat::S24In32Le,
                SampleFormat::S32Le,
            ],
        },
    }]
}

/// The bytes `len` long of the pattern, from byte `start` of the stream: byte `n` is `n % 251`,
/// so a lost, repeated or reordered byte shows.
pub fn counting_bytes(start: u64, len: usize) -> Vec<u8> {
    (0..len as u64).map(|i| ((start + i) % 251) as u8).collect()
}

struct Feed {
    producer: Producer,
    /// The next byte of the pattern.
    next: u64,
}

/// An open input. Its stream ends with `stop`.
pub struct CaptureInput {
    feed: Mutex<Option<Feed>>,
    counters: Arc<RtCounters>,
    stopped: AtomicBool,
}

/// Open the input `spec` names, delivering into `producer` and counting in `counters`.
pub fn open(
    spec: OpenSpec,
    producer: Producer,
    counters: Arc<RtCounters>,
) -> Result<CaptureInput, InputError> {
    if spec.device.as_str() != FAKE_INPUT {
        return Err(InputError::NotFound(spec.device));
    }
    counters.set_driver(1, spec.layout.rate().get());
    Ok(CaptureInput {
        feed: Mutex::new(Some(Feed { producer, next: 0 })),
        counters,
        stopped: AtomicBool::new(false),
    })
}

impl CaptureInput {
    fn feed(&self) -> MutexGuard<'_, Option<Feed>> {
        // A panic while holding it leaves nothing half-done: the guard is only a push.
        self.feed.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Whether the graph ran on this input's clock, at the recorded rate. The fake always
    /// says so.
    pub fn clock(&self) -> ClockVerdict {
        ClockVerdict::BitExact {
            driver: FAKE_INPUT.to_string(),
        }
    }

    /// End the stream: the producer is let go, so nothing more is delivered.
    pub fn stop(&self) {
        self.stopped.store(true, Ordering::SeqCst);
        *self.feed() = None;
    }

    /// Deliver `frames` frames of the pattern in one callback; the frames the ring took. The
    /// fake's own: a real input delivers on its own thread.
    pub fn produce(&self, frames: usize) -> usize {
        let mut feed = self.feed();
        let Some(feed) = feed.as_mut() else {
            return 0;
        };
        let bytes = counting_bytes(feed.next, frames * feed.producer.frame_bytes());
        self.counters.callback();
        feed.next += bytes.len() as u64;
        feed.producer.push(&bytes)
    }

    /// Simulate the device going away, as the PipeWire input reports it: nothing more is
    /// delivered, and the counters say the device is lost. The fake's own.
    pub fn lose_device(&self) {
        *self.feed() = None;
        self.counters.set_device_lost();
    }

    /// Whether `stop` was called.
    pub fn is_stopped(&self) -> bool {
        self.stopped.load(Ordering::SeqCst)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use capture_session::{ring, Layout};
    use pretty_assertions::assert_eq;

    fn spec(device: &str) -> OpenSpec {
        OpenSpec {
            device: device.parse().unwrap(),
            layout: Layout::new(48_000, 2, SampleFormat::S16Le).unwrap(),
        }
    }

    fn opened(frames: usize) -> (CaptureInput, capture_session::Consumer, Arc<RtCounters>) {
        let counters = RtCounters::new();
        let (producer, consumer) = ring(4, frames, counters.clone());
        let input = open(spec(FAKE_INPUT), producer, counters.clone()).unwrap();
        (input, consumer, counters)
    }

    #[test]
    fn the_fake_lists_one_stereo_input_with_formats_to_choose_from() {
        let inputs = list_inputs();
        assert_eq!(inputs.len(), 1);
        assert_eq!(inputs[0].name.as_str(), FAKE_INPUT);
        assert_eq!(inputs[0].channels, 2);
        assert!(inputs[0].offered.rates.contains(&48_000));
    }

    #[test]
    fn another_input_is_not_found() {
        let (producer, _) = ring(4, 8, RtCounters::new());
        let error = open(spec("nope"), producer, RtCounters::new())
            .err()
            .unwrap();
        assert_eq!(error, InputError::NotFound("nope".parse().unwrap()));
    }

    #[test]
    fn produce_pushes_the_counting_pattern_on_demand_and_counts_the_callback() {
        let (input, mut consumer, counters) = opened(64);
        assert_eq!(input.produce(3), 3);
        assert_eq!(input.produce(2), 2);
        let mut out = [0u8; 64];
        let n = consumer.pop(&mut out);
        assert_eq!(&out[..n], &counting_bytes(0, 20)[..]);
        assert_eq!(counters.callbacks(), 2);
        assert_eq!(counters.graph_rate(), 48_000);
    }

    #[test]
    fn what_the_ring_cannot_take_is_dropped_and_counted_like_a_real_overflow() {
        let (input, _consumer, counters) = opened(4);
        assert_eq!(input.produce(6), 4);
        assert_eq!(counters.dropped_frames(), 2);
    }

    #[test]
    fn a_lost_device_delivers_nothing_more_and_is_flagged_but_is_not_stopped() {
        let (input, mut consumer, counters) = opened(8);
        input.produce(2);
        input.lose_device();
        assert!(counters.device_lost());
        assert_eq!(input.produce(1), 0);
        assert!(!input.is_stopped());
        let mut out = [0u8; 32];
        assert_eq!(consumer.pop(&mut out), 8, "what came before is still there");
    }

    #[test]
    fn stop_ends_the_stream_and_the_clock_is_bit_exact() {
        let (input, mut consumer, _) = opened(8);
        assert_eq!(
            input.clock(),
            ClockVerdict::BitExact {
                driver: "fake".into()
            }
        );
        input.produce(1);
        input.stop();
        assert!(input.is_stopped());
        assert_eq!(input.produce(1), 0);
        let mut out = [0u8; 16];
        assert_eq!(consumer.pop(&mut out), 4);
    }
}
