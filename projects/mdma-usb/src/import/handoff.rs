//! A rendezvous between the stage that copies takes from the card and the stage that finishes
//! them (slice 3b.4e): the producer's `put` returns once the consumer has taken the item, so
//! that at most one take is waiting (staged, with another copying behind it) and staging is
//! bounded by 4 times the largest file.
//!
//! Each side works through its end ([`ProducerEnd`], [`ConsumerEnd`]); dropping an end closes
//! that side, so a stage that returns early or panics cannot leave the other waiting for it.
//!
//! Either side can be told to stop by a `stop` closure that is looked at every [`POLL`] while it
//! waits, so a cancel or a halt is seen without wiring the stop to this condvar. The interval is
//! how often to look, never something to depend on.

use std::sync::{Condvar, Mutex, MutexGuard};
use std::time::Duration;

/// How often a waiting side looks at its `stop` again.
const POLL: Duration = Duration::from_millis(100);

/// What [`ConsumerEnd::take`] came to.
#[derive(Debug, PartialEq, Eq)]
pub enum Took<T> {
    /// The producer's item, now the consumer's.
    Item(T),
    /// The producer is closed and nothing is on offer: no more come.
    Finished,
    /// `stop` turned true first.
    Stopped,
}

struct Slot<T> {
    /// The item on offer, until the consumer takes it.
    offered: Option<T>,
    producer_closed: bool,
    consumer_closed: bool,
}

pub struct Handoff<T> {
    slot: Mutex<Slot<T>>,
    changed: Condvar,
}

impl<T> Default for Handoff<T> {
    fn default() -> Self {
        Handoff {
            slot: Mutex::new(Slot {
                offered: None,
                producer_closed: false,
                consumer_closed: false,
            }),
            changed: Condvar::new(),
        }
    }
}

impl<T> Handoff<T> {
    fn slot(&self) -> MutexGuard<'_, Slot<T>> {
        self.slot.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// The offering side. Dropping it closes the producer: a consumer that has taken what was
    /// offered gets [`Took::Finished`].
    pub fn producer(&self) -> ProducerEnd<'_, T> {
        ProducerEnd { handoff: self }
    }

    /// The taking side. Dropping it closes the consumer: an item on offer goes back to the
    /// producer.
    pub fn consumer(&self) -> ConsumerEnd<'_, T> {
        ConsumerEnd { handoff: self }
    }
}

pub struct ProducerEnd<'a, T> {
    handoff: &'a Handoff<T>,
}

impl<T> ProducerEnd<'_, T> {
    /// Offer `item` and wait until the consumer has taken it. `Err(item)` gives it back when
    /// `stop` turns true first, the consumer is closed, or the producer is (it is not to offer
    /// more): the caller leaves it for the sweep.
    pub fn put(&self, item: T, stop: &dyn Fn() -> bool) -> Result<(), T> {
        let handoff = self.handoff;
        let mut slot = handoff.slot();
        if slot.consumer_closed || slot.producer_closed || stop() {
            return Err(item);
        }
        slot.offered = Some(item);
        handoff.changed.notify_all();
        loop {
            if slot.offered.is_none() {
                return Ok(());
            }
            if slot.consumer_closed || stop() {
                let item = slot.offered.take().expect("the item is on offer");
                handoff.changed.notify_all();
                return Err(item);
            }
            slot = handoff
                .changed
                .wait_timeout(slot, POLL)
                .unwrap_or_else(|p| p.into_inner())
                .0;
        }
    }
}

impl<T> Drop for ProducerEnd<'_, T> {
    fn drop(&mut self) {
        self.handoff.slot().producer_closed = true;
        self.handoff.changed.notify_all();
    }
}

pub struct ConsumerEnd<'a, T> {
    handoff: &'a Handoff<T>,
}

impl<T> ConsumerEnd<'_, T> {
    /// Wait for the producer's next item. `stop` is looked at first, so that a consumer that was
    /// told to stop takes nothing more; what is left on offer goes back to the producer when it
    /// stops too, or the consumer closes.
    pub fn take(&self, stop: &dyn Fn() -> bool) -> Took<T> {
        let handoff = self.handoff;
        let mut slot = handoff.slot();
        loop {
            if stop() {
                return Took::Stopped;
            }
            if let Some(item) = slot.offered.take() {
                handoff.changed.notify_all();
                return Took::Item(item);
            }
            if slot.producer_closed {
                return Took::Finished;
            }
            slot = handoff
                .changed
                .wait_timeout(slot, POLL)
                .unwrap_or_else(|p| p.into_inner())
                .0;
        }
    }
}

impl<T> Drop for ConsumerEnd<'_, T> {
    fn drop(&mut self) {
        self.handoff.slot().consumer_closed = true;
        self.handoff.changed.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::bounded;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc;

    fn no() -> bool {
        false
    }

    fn yes() -> bool {
        true
    }

    #[test]
    fn an_item_put_is_the_item_taken_and_put_returns_once_it_is() {
        bounded(|| {
            let handoff = Handoff::default();
            let consumer = handoff.consumer();
            std::thread::scope(|scope| {
                let producer = scope.spawn(|| handoff.producer().put("take", &no));
                assert_eq!(consumer.take(&no), Took::Item("take"));
                assert_eq!(producer.join().unwrap(), Ok(()));
            });
        });
    }

    #[test]
    fn put_with_stop_already_true_gives_the_item_back() {
        let handoff = Handoff::default();
        let producer = handoff.producer();
        assert_eq!(producer.put("take", &yes), Err("take"));
        // Nothing was left on offer.
        drop(producer);
        assert_eq!(handoff.consumer().take(&no), Took::Finished);
    }

    #[test]
    fn put_after_the_consumer_closed_gives_the_item_back() {
        let handoff = Handoff::default();
        drop(handoff.consumer());
        assert_eq!(handoff.producer().put("take", &no), Err("take"));
    }

    #[test]
    fn put_after_the_producer_closed_gives_the_item_back() {
        let handoff = Handoff::default();
        let producer = handoff.producer();
        drop(handoff.producer());
        assert_eq!(producer.put("take", &no), Err("take"));
    }

    #[test]
    fn a_put_that_waits_is_given_the_item_back_when_the_consumer_end_is_dropped() {
        bounded(|| {
            let handoff = Handoff::default();
            let consumer = handoff.consumer();
            let (offered, offered_rx) = mpsc::channel();
            std::thread::scope(|scope| {
                let producer = scope.spawn(|| {
                    // The stop closure runs while the item is waiting: tell the test it is on offer.
                    let stop = || {
                        let _ = offered.send(());
                        false
                    };
                    handoff.producer().put("take", &stop)
                });
                // The first look at stop is before the offer, the second while it waits.
                offered_rx.recv().unwrap();
                offered_rx.recv().unwrap();
                drop(consumer);
                assert_eq!(producer.join().unwrap(), Err("take"));
            });
        });
    }

    #[test]
    fn a_put_that_waits_is_given_the_item_back_when_stop_turns_true() {
        bounded(|| {
            let handoff = Handoff::default();
            let stopped = AtomicBool::new(false);
            let (offered, offered_rx) = mpsc::channel();
            std::thread::scope(|scope| {
                let producer = scope.spawn(|| {
                    let stop = || {
                        let _ = offered.send(());
                        stopped.load(Ordering::SeqCst)
                    };
                    handoff.producer().put("take", &stop)
                });
                offered_rx.recv().unwrap();
                offered_rx.recv().unwrap();
                stopped.store(true, Ordering::SeqCst);
                assert_eq!(producer.join().unwrap(), Err("take"));
            });
            // The item is gone from the slot, and the producer's end was dropped: finished.
            assert_eq!(handoff.consumer().take(&no), Took::Finished);
        });
    }

    #[test]
    fn take_after_the_producer_end_is_dropped_with_nothing_offered_is_finished() {
        let handoff: Handoff<u8> = Handoff::default();
        drop(handoff.producer());
        assert_eq!(handoff.consumer().take(&no), Took::Finished);
    }

    #[test]
    fn take_with_stop_true_is_stopped() {
        let handoff: Handoff<u8> = Handoff::default();
        assert_eq!(handoff.consumer().take(&yes), Took::Stopped);
    }

    #[test]
    fn a_consumer_that_stopped_and_closed_hands_the_next_offer_back() {
        let handoff = Handoff::default();
        let consumer = handoff.consumer();
        assert_eq!(consumer.take(&yes), Took::Stopped);
        drop(consumer);
        assert_eq!(handoff.producer().put("take", &no), Err("take"));
    }

    #[test]
    fn a_producer_offering_three_items_is_read_in_order_and_then_finished() {
        bounded(|| {
            let handoff = Handoff::default();
            let consumer = handoff.consumer();
            let read = std::thread::scope(|scope| {
                scope.spawn(|| {
                    // Dropped at the end of the closure: the consumer then sees `Finished`.
                    let producer = handoff.producer();
                    for item in 1..=3 {
                        producer.put(item, &no).unwrap();
                    }
                });
                let mut read = Vec::new();
                while let Took::Item(item) = consumer.take(&no) {
                    read.push(item);
                }
                read
            });
            assert_eq!(read, [1, 2, 3]);
            assert_eq!(consumer.take(&no), Took::Finished);
        });
    }

    #[test]
    fn a_producer_that_panics_does_not_leave_the_consumer_waiting() {
        bounded(|| {
            let handoff: Handoff<u8> = Handoff::default();
            let consumer = handoff.consumer();
            std::thread::scope(|scope| {
                let producer = scope.spawn(|| {
                    let _producer = handoff.producer();
                    panic!("the producer stage failed");
                });
                assert_eq!(consumer.take(&no), Took::Finished);
                assert!(producer.join().is_err());
            });
        });
    }
}
