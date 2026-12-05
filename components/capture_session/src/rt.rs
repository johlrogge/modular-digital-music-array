//! The real-time half of a capture: what the audio callback does (`Producer::push`), and the
//! counters it keeps. It never allocates, locks or waits: it copies whole frames into a ring
//! the writer thread drains, and counts what does not fit.

use crate::format::Layout;
use ringbuf::{HeapConsumer, HeapProducer, HeapRb};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;

/// What the callback and the driver report, as atomics: read by the writer thread and the
/// status, written in the callback.
#[derive(Debug, Default)]
pub struct RtCounters {
    dropped_frames: AtomicU64,
    /// One more than the stream offset of the first dropped frame; 0 while none is.
    first_drop_after: AtomicU64,
    callbacks: AtomicU64,
    missing_buffers: AtomicU64,
    driver_id: AtomicU32,
    graph_rate: AtomicU32,
    /// The device went away (or stopped delivering): set by the input, read by the writer.
    device_lost: AtomicBool,
}

impl RtCounters {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    /// A buffer arrived (also one with nothing in it).
    pub fn callback(&self) {
        self.callbacks.fetch_add(1, Ordering::Relaxed);
    }

    /// The device had no buffer to give when the graph asked.
    pub fn missing_buffer(&self) {
        self.missing_buffers.fetch_add(1, Ordering::Relaxed);
    }

    /// The node that drives the graph, and the rate the graph runs at.
    pub fn set_driver(&self, id: u32, graph_rate: u32) {
        self.driver_id.store(id, Ordering::Relaxed);
        self.graph_rate.store(graph_rate, Ordering::Relaxed);
    }

    /// The input lost its device: nothing more will arrive. The writer ends the session with
    /// what it has. Once set, it stays set.
    pub fn set_device_lost(&self) {
        // Release: the frames pushed before the loss are in the ring before the flag is seen.
        self.device_lost.store(true, Ordering::Release);
    }

    pub fn device_lost(&self) -> bool {
        self.device_lost.load(Ordering::Acquire)
    }

    fn dropped(&self, at: u64, frames: u64) {
        self.dropped_frames.fetch_add(frames, Ordering::Relaxed);
        // Only the first drop is kept.
        let _ =
            self.first_drop_after
                .compare_exchange(0, at + 1, Ordering::Relaxed, Ordering::Relaxed);
    }

    pub fn dropped_frames(&self) -> u64 {
        self.dropped_frames.load(Ordering::Relaxed)
    }

    /// The stream offset (in frames) of the first frame that was dropped.
    pub fn first_drop_at(&self) -> Option<u64> {
        self.first_drop_after.load(Ordering::Relaxed).checked_sub(1)
    }

    pub fn callbacks(&self) -> u64 {
        self.callbacks.load(Ordering::Relaxed)
    }

    pub fn missing_buffers(&self) -> u64 {
        self.missing_buffers.load(Ordering::Relaxed)
    }

    pub fn driver_id(&self) -> u32 {
        self.driver_id.load(Ordering::Relaxed)
    }

    pub fn graph_rate(&self) -> u32 {
        self.graph_rate.load(Ordering::Relaxed)
    }
}

/// The callback's end of the ring.
pub struct Producer {
    ring: HeapProducer<u8>,
    frame_bytes: usize,
    counters: Arc<RtCounters>,
    /// Frames offered so far, taken or not: the stream offset of the next one.
    offered: u64,
}

impl Producer {
    pub fn frame_bytes(&self) -> usize {
        self.frame_bytes
    }

    /// Copy the whole frames of `bytes` into the ring; a frame that does not fit is dropped
    /// whole (and counted), never cut, so the stream stays aligned to frames. Bytes after the
    /// last whole frame are ignored. Returns the frames taken. No allocation, no lock.
    pub fn push(&mut self, bytes: &[u8]) -> usize {
        let frames = bytes.len() / self.frame_bytes;
        let room = self.ring.free_len() / self.frame_bytes;
        let take = frames.min(room);
        self.ring.push_slice(&bytes[..take * self.frame_bytes]);
        let lost = (frames - take) as u64;
        if lost > 0 {
            self.counters.dropped(self.offered + take as u64, lost);
        }
        self.offered += frames as u64;
        take
    }
}

/// The writer's end of the ring.
pub struct Consumer {
    ring: HeapConsumer<u8>,
    frame_bytes: usize,
}

impl Consumer {
    /// Move whole frames into `out` (as many as fit and are there); the bytes moved.
    pub fn pop(&mut self, out: &mut [u8]) -> usize {
        let room = out.len() / self.frame_bytes * self.frame_bytes;
        let there = self.ring.len() / self.frame_bytes * self.frame_bytes;
        let take = room.min(there);
        self.ring.pop_slice(&mut out[..take])
    }
}

/// A ring of `frames` frames of `frame_bytes` each.
pub fn ring(frame_bytes: usize, frames: usize, counters: Arc<RtCounters>) -> (Producer, Consumer) {
    let (producer, consumer) = HeapRb::<u8>::new(frame_bytes * frames).split();
    (
        Producer {
            ring: producer,
            frame_bytes,
            counters,
            offered: 0,
        },
        Consumer {
            ring: consumer,
            frame_bytes,
        },
    )
}

/// The ring a session of `layout` is given: `seconds` of audio, allocated once at its start.
pub fn ring_for(layout: &Layout, seconds: u32, counters: Arc<RtCounters>) -> (Producer, Consumer) {
    ring(
        layout.device_frame_bytes(),
        layout.rate().get() as usize * seconds as usize,
        counters,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    /// 2-byte frames numbered 0, 1, 2 ... in the first byte.
    fn frames(range: std::ops::Range<u8>) -> Vec<u8> {
        range.flat_map(|n| [n, 0xEE]).collect()
    }

    #[test]
    fn what_fits_is_taken_and_the_rest_is_dropped_whole_and_counted() {
        let counters = RtCounters::new();
        let (mut producer, mut consumer) = ring(2, 8, counters.clone());
        assert_eq!(producer.push(&frames(0..10)), 8);
        assert_eq!(counters.dropped_frames(), 2);
        assert_eq!(counters.first_drop_at(), Some(8));

        // Full: every further frame is dropped, the first drop stays where it was.
        assert_eq!(producer.push(&frames(10..13)), 0);
        assert_eq!(counters.dropped_frames(), 5);
        assert_eq!(counters.first_drop_at(), Some(8));

        let mut out = vec![0u8; 64];
        let n = consumer.pop(&mut out);
        assert_eq!(&out[..n], &frames(0..8)[..]);

        // Room again: frames are taken and the offset counts the dropped ones too.
        assert_eq!(producer.push(&frames(20..22)), 2);
        assert_eq!(counters.dropped_frames(), 5);
    }

    #[test]
    fn a_partial_frame_is_never_pushed() {
        let counters = RtCounters::new();
        let (mut producer, mut consumer) = ring(4, 8, counters.clone());
        // Two whole frames and half of a third.
        assert_eq!(producer.push(&[1, 2, 3, 4, 5, 6, 7, 8, 9, 10]), 2);
        assert_eq!(counters.dropped_frames(), 0);
        let mut out = [0u8; 32];
        assert_eq!(consumer.pop(&mut out), 8);
        assert_eq!(consumer.pop(&mut out), 0);
    }

    #[test]
    fn the_first_drop_is_the_offset_in_the_stream_not_in_the_call() {
        let counters = RtCounters::new();
        let (mut producer, mut consumer) = ring(2, 4, counters.clone());
        assert_eq!(producer.push(&frames(0..3)), 3);
        let mut out = [0u8; 64];
        consumer.pop(&mut out);
        // 3 frames offered before; room for 4 of the 6 offered now: the stream's frames 7 and
        // 8 are lost, and the first of them is at offset 7.
        assert_eq!(producer.push(&frames(3..9)), 4);
        assert_eq!(counters.dropped_frames(), 2);
        assert_eq!(counters.first_drop_at(), Some(3 + 4));
    }

    #[test]
    fn pop_moves_whole_frames_only_and_no_more_than_the_buffer_holds() {
        let counters = RtCounters::new();
        let (mut producer, mut consumer) = ring(2, 8, counters);
        producer.push(&frames(0..5));
        // A buffer of 3 bytes holds one frame.
        let mut small = [0u8; 3];
        assert_eq!(consumer.pop(&mut small), 2);
        assert_eq!(small[..2], frames(0..1)[..]);
        let mut rest = [0u8; 64];
        let n = consumer.pop(&mut rest);
        assert_eq!(&rest[..n], &frames(1..5)[..]);
    }

    #[test]
    fn the_driver_and_the_callbacks_are_counted() {
        let counters = RtCounters::new();
        assert_eq!(counters.first_drop_at(), None);
        counters.callback();
        counters.callback();
        counters.missing_buffer();
        counters.set_driver(42, 48_000);
        assert_eq!(
            (
                counters.callbacks(),
                counters.missing_buffers(),
                counters.driver_id(),
                counters.graph_rate()
            ),
            (2, 1, 42, 48_000)
        );
    }
}
