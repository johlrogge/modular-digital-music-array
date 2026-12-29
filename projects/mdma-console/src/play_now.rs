//! The idle guard for "start", and the queue commands.
//!
//! `PlayQueue` on a playing deck pops the next track and cuts off the current one; on a paused
//! deck it resumes. "Start" must never do either by accident, so the only way to build the
//! command that ends in `PlayQueue` is to hold an [`Idle`], and the only way to get an [`Idle`]
//! is [`require_idle`] on what the playback service reported as loaded.
//!
//! "Play now" is not guarded: it is a deliberate click and always plays (the console sends one
//! `QueueNow`, which playback runs atomically). Opening a row never plays anything.

use crate::api::queue_entries;
use media_protocol::{CanonicalHash, Command, PlayRef, QueuePlace};

/// Proof that nothing is loaded. Only [`require_idle`] can make one.
pub struct Idle(());

/// Why the guard refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Busy {
    /// This is loaded (playing or paused): a track, or a recording held as a listen.
    Loaded(PlayRef),
}

/// `now` is the answer to `NowPlaying`: `Some` for playing and paused alike.
pub fn require_idle(now: Option<PlayRef>) -> Result<Idle, Busy> {
    match now {
        None => Ok(Idle(())),
        Some(hash) => Err(Busy::Loaded(hash)),
    }
}

/// Start whatever is at the head of the queue.
pub fn start_command(_idle: Idle) -> Command {
    Command::PlayQueue
}

/// One `QueueInsert` of the whole set in the order given, which playback applies atomically.
/// Only resolved hashes are taken, so nothing unresolved can be sent.
pub fn queue_insert_command(at: QueuePlace, hashes: &[CanonicalHash]) -> Command {
    Command::QueueInsert {
        at,
        entries: queue_entries(hashes.to_vec()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use media_protocol::{ContentHash, Deck};

    fn h(s: &str) -> ContentHash {
        ContentHash::new(s)
    }

    fn full(c: char) -> CanonicalHash {
        CanonicalHash::try_from(h(&format!("sha256:{}", c.to_string().repeat(64)))).unwrap()
    }

    use crate::test_support::describe;

    #[test]
    fn a_loaded_track_is_busy() {
        let loaded = PlayRef::Track(full('a'));
        let err = require_idle(Some(loaded.clone())).err().expect("busy");
        assert_eq!(err, Busy::Loaded(loaded));
    }

    #[test]
    fn a_recording_held_as_a_listen_is_busy() {
        let loaded = PlayRef::Recording("1b2c3d4e-5f60-4718-8293-a4b5c6d7e8f9".parse().unwrap());
        let err = require_idle(Some(loaded.clone())).err().expect("busy");
        assert_eq!(err, Busy::Loaded(loaded));
    }

    #[test]
    fn nothing_loaded_is_idle() {
        assert!(require_idle(None).is_ok());
    }

    #[test]
    fn queue_next_is_one_insert_in_the_order_given() {
        let command = queue_insert_command(
            QueuePlace::Next { deck: Deck::A },
            &[full('a'), full('b'), full('c')],
        );
        assert_eq!(
            describe(&command),
            format!("insert_next {},{},{}", full('a'), full('b'), full('c'))
        );
    }

    #[test]
    fn start_is_play_queue() {
        let idle = require_idle(None).ok().unwrap();
        assert!(matches!(start_command(idle), Command::PlayQueue));
    }

    #[test]
    fn queue_last_is_one_insert_in_the_order_given() {
        let command = queue_insert_command(QueuePlace::Last, &[full('a'), full('b')]);
        assert_eq!(
            describe(&command),
            format!("insert_last {},{}", full('a'), full('b'))
        );
    }
}
