//! Bounded retry with backoff, on an injected clock.
//!
//! For startup waits on a service that is running but not answering yet. The
//! caller decides what is worth retrying and what to say about it; this decides
//! when to ask again and when to stop. Time is injected ([`Clock`]), so a test
//! neither sleeps nor depends on how long attempts take.

use std::time::{Duration, Instant};

/// Time as a retry sees it.
pub trait Clock {
    /// Time since the wait began.
    fn elapsed(&self) -> Duration;
    fn sleep(&self, duration: Duration);
}

/// The wall clock, counting from [`RealClock::start`].
pub struct RealClock(Instant);

impl RealClock {
    pub fn start() -> Self {
        Self(Instant::now())
    }
}

impl Clock for RealClock {
    fn elapsed(&self) -> Duration {
        self.0.elapsed()
    }

    fn sleep(&self, duration: Duration) {
        std::thread::sleep(duration);
    }
}

/// A clock that only moves when told: sleeping advances it, nothing waits.
///
/// Shareable between threads (an `Arc<FakeClock>` can be held by the code under test and by the
/// test that moves it). A [`ticking`](FakeClock::ticking) one also moves by a fixed step each
/// time it is read, for code that times pieces of work by reading the clock before and after.
#[cfg(any(test, feature = "test-support"))]
#[derive(Default)]
pub struct FakeClock {
    state: std::sync::Mutex<FakeState>,
}

#[cfg(any(test, feature = "test-support"))]
#[derive(Default)]
struct FakeState {
    now: Duration,
    tick: Duration,
    slept: Vec<Duration>,
}

#[cfg(any(test, feature = "test-support"))]
impl FakeClock {
    /// A clock that moves by `step` after every read of [`Clock::elapsed`].
    pub fn ticking(step: Duration) -> Self {
        Self {
            state: std::sync::Mutex::new(FakeState {
                tick: step,
                ..FakeState::default()
            }),
        }
    }

    fn state(&self) -> std::sync::MutexGuard<'_, FakeState> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Let `duration` pass without a sleep: the time an attempt itself took.
    pub fn advance(&self, duration: Duration) {
        self.state().now += duration;
    }

    /// The sleeps so far, in order.
    pub fn slept(&self) -> Vec<Duration> {
        self.state().slept.clone()
    }
}

#[cfg(any(test, feature = "test-support"))]
impl Clock for FakeClock {
    fn elapsed(&self) -> Duration {
        let mut state = self.state();
        let (now, tick) = (state.now, state.tick);
        state.now = now + tick;
        now
    }

    fn sleep(&self, duration: Duration) {
        let mut state = self.state();
        state.now += duration;
        state.slept.push(duration);
    }
}

/// How long and how often to ask again.
pub struct Backoff {
    /// Waits between the first attempts.
    pub initial: Vec<Duration>,
    /// The wait after `initial` is used up, repeated.
    pub steady: Duration,
    /// How long one attempt may take, at worst. The next attempt only starts if
    /// it can still end within the deadline.
    pub attempt_budget: Duration,
    /// Total time, attempts included, after which the last failure is returned.
    pub deadline: Duration,
}

impl Backoff {
    /// The wait after the `attempt`th failure, never below 1 ms: every retry
    /// moves the clock, so any finite deadline ends the loop.
    pub fn delay(&self, attempt: usize) -> Duration {
        self.initial
            .get(attempt)
            .copied()
            .unwrap_or(self.steady)
            .max(Duration::from_millis(1))
    }
}

/// Run `attempt`, again while it fails with an error `retryable` accepts and the
/// next wait plus one more attempt still ends within the deadline. Any other
/// failure, or the last retryable one, is returned as it is. `on_retry` is told
/// of each failure that will be retried, and how long the wait is.
pub fn retry_while<T, E>(
    policy: &Backoff,
    clock: &dyn Clock,
    retryable: impl Fn(&E) -> bool,
    mut on_retry: impl FnMut(&E, Duration),
    mut attempt: impl FnMut() -> Result<T, E>,
) -> Result<T, E> {
    let mut retries = 0;
    loop {
        match attempt() {
            Err(e) if retryable(&e) => {
                let delay = policy.delay(retries);
                if clock.elapsed() + delay + policy.attempt_budget > policy.deadline {
                    return Err(e);
                }
                on_retry(&e, delay);
                clock.sleep(delay);
                retries += 1;
            }
            result => return result,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    fn secs(n: u64) -> Duration {
        Duration::from_secs(n)
    }

    /// 0.5, 1, 2 s, then every 4 s, within 30 s, attempts of up to 7 s.
    fn startup() -> Backoff {
        Backoff {
            initial: vec![ms(500), ms(1000), ms(2000)],
            steady: secs(4),
            attempt_budget: secs(7),
            deadline: secs(30),
        }
    }

    fn no_retry() -> Backoff {
        Backoff {
            initial: vec![],
            steady: Duration::ZERO,
            attempt_budget: Duration::ZERO,
            deadline: Duration::ZERO,
        }
    }

    fn always(_: &&str) -> bool {
        true
    }

    fn quiet(_: &&str, _: Duration) {}

    #[test]
    fn it_waits_for_what_comes_up_late() {
        let clock = FakeClock::default();
        let mut attempts = 0;

        let result = retry_while(&startup(), &clock, always, quiet, || {
            attempts += 1;
            if attempts <= 3 {
                Err("down")
            } else {
                Ok("up")
            }
        });

        assert_eq!(result, Ok("up"));
        assert_eq!(attempts, 4);
        assert_eq!(clock.slept(), [ms(500), ms(1000), ms(2000)]);
    }

    #[test]
    fn it_gives_up_on_what_never_comes_up_and_returns_the_last_failure() {
        let clock = FakeClock::default();
        let mut attempts = 0;

        let result: Result<(), usize> = retry_while(
            &startup(),
            &clock,
            |_| true,
            |_, _| {},
            || {
                attempts += 1;
                Err(attempts)
            },
        );

        assert_eq!(
            result,
            Err(attempts),
            "the last failure is the one returned"
        );
        assert!(attempts > 5, "{attempts}");
        // 0.5 + 1 + 2 + 4 x 4: the next wait and attempt no longer fit in 30 s.
        assert_eq!(clock.elapsed(), ms(19_500));
    }

    #[test]
    fn it_does_not_retry_what_is_not_retryable() {
        let clock = FakeClock::default();
        let mut attempts = 0;

        let result: Result<(), _> = retry_while(
            &startup(),
            &clock,
            |_: &&str| false,
            quiet,
            || {
                attempts += 1;
                Err("refused")
            },
        );

        assert_eq!(result, Err("refused"));
        assert_eq!(attempts, 1);
        assert!(clock.slept().is_empty());
    }

    #[test]
    fn no_retry_makes_exactly_one_attempt() {
        let clock = FakeClock::default();
        let mut attempts = 0;

        let result: Result<(), _> = retry_while(&no_retry(), &clock, always, quiet, || {
            attempts += 1;
            Err("down")
        });

        assert_eq!(result, Err("down"));
        assert_eq!(attempts, 1);
        assert!(clock.slept().is_empty());
    }

    #[test]
    fn a_policy_with_no_waits_still_ends_at_its_deadline() {
        let clock = FakeClock::default();
        let policy = Backoff {
            initial: vec![],
            steady: Duration::ZERO,
            attempt_budget: Duration::ZERO,
            deadline: ms(50),
        };
        let mut attempts = 0;

        let _: Result<(), _> = retry_while(&policy, &clock, always, quiet, || {
            attempts += 1;
            Err("down")
        });

        // One attempt, then one per 1 ms wait up to the deadline.
        assert_eq!(attempts, 51);
    }

    #[test]
    fn attempts_that_take_time_count_toward_the_deadline() {
        let clock = FakeClock::default();

        let result: Result<(), _> = retry_while(&startup(), &clock, always, quiet, || {
            // Each attempt takes all of its budget before it fails.
            clock.advance(secs(7));
            Err("down")
        });

        assert!(result.is_err());
        assert!(clock.elapsed() <= secs(30), "{:?}", clock.elapsed());
        assert_eq!(clock.elapsed(), ms(22_500));
    }

    #[test]
    fn the_next_attempt_is_not_started_if_it_could_end_after_the_deadline() {
        let clock = FakeClock::default();
        let policy = Backoff {
            initial: vec![secs(1)],
            steady: secs(1),
            attempt_budget: secs(5),
            deadline: secs(6),
        };
        let mut attempts = 0;

        let _: Result<(), _> = retry_while(&policy, &clock, always, quiet, || {
            attempts += 1;
            Err("down")
        });

        // 0 + 1 + 5 is exactly the deadline: one retry fits, and then 1 + 1 + 5 does not.
        assert_eq!(attempts, 2);
    }

    #[test]
    fn on_retry_is_told_of_each_retried_failure_with_its_wait() {
        let clock = FakeClock::default();
        let mut told = Vec::new();
        let mut attempts = 0;

        let _ = retry_while(
            &startup(),
            &clock,
            always,
            |e: &&str, wait| told.push((*e, wait)),
            || {
                attempts += 1;
                if attempts < 3 {
                    Err("down")
                } else {
                    Ok(())
                }
            },
        );

        assert_eq!(told, [("down", ms(500)), ("down", ms(1000))]);
    }

    #[test]
    fn the_wait_is_never_below_a_millisecond() {
        assert_eq!(no_retry().delay(0), ms(1));
        assert_eq!(startup().delay(0), ms(500));
        assert_eq!(startup().delay(3), secs(4));
        assert_eq!(startup().delay(99), secs(4));
    }

    #[test]
    fn a_ticking_clock_moves_by_its_step_each_time_it_is_read() {
        let clock = FakeClock::ticking(secs(3));
        assert_eq!(clock.elapsed(), secs(0));
        assert_eq!(clock.elapsed(), secs(3));
        clock.advance(secs(10));
        clock.sleep(secs(1));
        assert_eq!(clock.elapsed(), secs(17));
        assert_eq!(
            FakeClock::default().elapsed(),
            secs(0),
            "no step by default"
        );
    }

    #[test]
    fn the_real_clock_counts_from_its_start() {
        let clock = RealClock::start();
        clock.sleep(ms(2));
        assert!(clock.elapsed() >= ms(2));
    }
}
