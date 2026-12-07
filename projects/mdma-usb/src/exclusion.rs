//! One background job at a time: an import or a render, never both (ADR-039 §8, §9).
//!
//! Both jobs read and write the take store's file system for minutes to hours at the lowest
//! priority, and the node plays music meanwhile. Two at once would make each slower and the
//! playback no safer, so a job that starts claims the node's one slot, and a request that finds
//! it taken is refused with the kind of job that holds it.

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};

/// The kinds of job that take the slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Job {
    Import,
    Render,
    /// A purge or an empty of the bin, or the sweep that finishes a purge: it deletes audio, so
    /// no import or render runs meanwhile (ADR-039 §11).
    Delete,
    /// The adoption of a capture session: its WAV parts become takes (ADR-044 §3). It reads and
    /// writes the take store's file system like an import.
    Adopt,
    /// The plan or the copy of an import of a drive's music (ADR-048): it reads a whole drive and
    /// writes the inbox, and blocks renders and adoptions meanwhile (ADR-048 §7).
    DriveImport,
}

impl Job {
    /// What holds the slot, as a refusal says it (`busy: <this> is running`).
    pub fn describe(self) -> &'static str {
        match self {
            Job::Import => "an import of a recorder's card",
            Job::Render => "a render",
            Job::Delete => "a purge of the bin",
            Job::Adopt => "the adoption of a capture",
            Job::DriveImport => "an import of a drive",
        }
    }
}

/// The node's one slot for a background job.
#[derive(Default)]
pub struct JobSlot {
    held: Mutex<Option<Job>>,
    /// Signalled when the slot is freed.
    freed: Condvar,
}

/// Held for as long as a job runs; dropping it frees the slot.
pub struct Lease {
    slot: Arc<JobSlot>,
}

impl Drop for Lease {
    fn drop(&mut self) {
        *self.slot.held() = None;
        self.slot.freed.notify_all();
    }
}

/// Run `work` on a thread called `name`, as the background job that holds `lease`, and say how it
/// went to `settle`: the one way both supervisors start a job.
///
/// - `lower` is the thread's first act, **inside** the panic guard: whatever fails in it or in
///   `work` is a panic that is caught, and `settle` is told (`None`), so the status never stays
///   "running" for a job that is gone.
/// - `settle` writes the final status. It runs before anything is released, so whoever waits for
///   the slot finds the status final.
/// - Then the slot is freed, and then `guard` (what the job holds besides the slot: an import's
///   running mark) is dropped. The slot goes first so that whoever sees the job over (the mark
///   gone) finds the slot free and can start what it likes at once; a render has no mark, and
///   its slot is the last thing to go, as its waiters want.
///
/// The caller claims the slot before it calls this (an import must look at its card first, with
/// the slot held, and answers with the refusal of its own kind). A thread that cannot be started
/// is the `Err`: the closure, and with it `lease` and `guard`, went when the spawn failed, and
/// `settle` is not called.
pub fn spawn_job<T, G>(
    lease: Lease,
    guard: G,
    name: &'static str,
    lower: fn(),
    work: impl FnOnce() -> T + Send + 'static,
    settle: impl FnOnce(Option<T>) + Send + 'static,
) -> std::io::Result<()>
where
    T: Send + 'static,
    G: Send + 'static,
{
    std::thread::Builder::new()
        .name(name.into())
        .spawn(move || {
            let outcome = catch_unwind(AssertUnwindSafe(|| {
                lower();
                work()
            }))
            .ok();
            settle(outcome);
            drop(lease);
            drop(guard);
        })
        .map(|_| ())
}

impl JobSlot {
    fn held(&self) -> MutexGuard<'_, Option<Job>> {
        self.held.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Take the slot for `job`, or say which job has it.
    pub fn claim(self: &Arc<Self>, job: Job) -> Result<Lease, Job> {
        let mut held = self.held();
        match *held {
            Some(running) => Err(running),
            None => {
                *held = Some(job);
                Ok(Lease {
                    slot: Arc::clone(self),
                })
            }
        }
    }

    /// The job that has the slot, if one does.
    #[cfg(test)]
    pub fn running(&self) -> Option<Job> {
        *self.held()
    }

    /// Wait up to `timeout` for no job to hold the slot, without asking one to stop: a test waits
    /// for the end of the job it started.
    #[cfg(test)]
    pub fn wait_until_free(&self, timeout: std::time::Duration) -> bool {
        let held = self.held();
        let (held, _) = self
            .freed
            .wait_timeout_while(held, timeout, |held| held.is_some())
            .unwrap_or_else(|p| p.into_inner());
        held.is_none()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_slot_is_held_by_one_job_and_the_refusal_names_it() {
        let slot = Arc::new(JobSlot::default());
        assert_eq!(slot.running(), None);
        let import = slot.claim(Job::Import).unwrap();
        assert_eq!(slot.running(), Some(Job::Import));
        assert_eq!(slot.claim(Job::Render).err(), Some(Job::Import));
        assert_eq!(slot.claim(Job::Import).err(), Some(Job::Import));
        drop(import);
        assert_eq!(slot.running(), None);

        let render = slot.claim(Job::Render).unwrap();
        assert_eq!(slot.claim(Job::Import).err(), Some(Job::Render));
        assert_eq!(slot.claim(Job::Render).err(), Some(Job::Render));
        drop(render);
        assert!(slot.claim(Job::Import).is_ok());
    }

    #[test]
    fn a_lease_dropped_by_a_panic_frees_the_slot() {
        let slot = Arc::new(JobSlot::default());
        let thread_slot = Arc::clone(&slot);
        let panicked = std::thread::spawn(move || {
            let _lease = thread_slot.claim(Job::Render).unwrap();
            panic!("the job panicked");
        })
        .join();
        assert!(panicked.is_err());
        assert_eq!(slot.running(), None);
    }

    /// What a job holds besides the slot: on drop it notes whether the slot is free by then, and
    /// its sender (the test's way to wait for the end of the job) goes with it.
    struct Mark {
        slot: Arc<JobSlot>,
        free_when_dropped: Arc<Mutex<Option<bool>>>,
        _ended: std::sync::mpsc::Sender<()>,
    }

    impl Drop for Mark {
        fn drop(&mut self) {
            *self.free_when_dropped.lock().unwrap() = Some(self.slot.running().is_none());
        }
    }

    /// Start a job over `work` and wait for all of it to be over; what `settle` saw.
    fn run_job<T: Send + 'static>(
        work: impl FnOnce() -> T + Send + 'static,
        lower: fn(),
    ) -> (Option<T>, Option<bool>, Option<bool>) {
        let slot = Arc::new(JobSlot::default());
        let (ended, over) = std::sync::mpsc::channel::<()>();
        let free_when_dropped = Arc::new(Mutex::new(None));
        let mark = Mark {
            slot: Arc::clone(&slot),
            free_when_dropped: Arc::clone(&free_when_dropped),
            _ended: ended,
        };
        let settled = Arc::new(Mutex::new(None));
        let (seen, watched) = (Arc::clone(&settled), Arc::clone(&slot));
        spawn_job(
            slot.claim(Job::Render).unwrap(),
            mark,
            "usb-test-job",
            lower,
            work,
            move |outcome| {
                // The final status is written while the slot is still held.
                *seen.lock().unwrap() = Some((outcome, watched.running().is_some()));
            },
        )
        .unwrap();
        // Every sender is dropped when the job has dropped its mark: the very last thing.
        assert!(over.recv().is_err());
        let (outcome, held_at_settle) = settled.lock().unwrap().take().unwrap();
        let free = *free_when_dropped.lock().unwrap();
        (outcome, Some(held_at_settle), free)
    }

    fn nothing() {}

    #[test]
    fn a_job_settles_with_its_result_while_the_slot_is_held_then_frees_it_before_its_mark() {
        let (outcome, held_at_settle, free_at_mark) = run_job(|| 7, nothing);
        assert_eq!(outcome, Some(7));
        assert_eq!(held_at_settle, Some(true));
        assert_eq!(free_at_mark, Some(true), "the slot goes before the mark");
    }

    #[test]
    fn a_panic_in_the_work_settles_with_none_and_still_frees_everything() {
        let (outcome, held_at_settle, free_at_mark) =
            run_job(|| -> u8 { panic!("the work broke") }, nothing);
        assert_eq!(outcome, None);
        assert_eq!(held_at_settle, Some(true));
        assert_eq!(free_at_mark, Some(true));
    }

    fn lowering_that_breaks() {
        panic!("the priority could not be lowered");
    }

    #[test]
    fn lowering_is_inside_the_guard_so_a_panic_in_it_is_settled_too() {
        let (outcome, _, free_at_mark) = run_job(|| 1, lowering_that_breaks);
        assert_eq!(outcome, None);
        assert_eq!(free_at_mark, Some(true));
    }

    #[test]
    fn the_job_runs_on_a_thread_of_the_name_given_after_lowering() {
        static LOWERED_ON: Mutex<Vec<String>> = Mutex::new(Vec::new());
        fn lower() {
            LOWERED_ON
                .lock()
                .unwrap()
                .push(std::thread::current().name().unwrap_or("").to_string());
        }
        let (outcome, ..) = run_job(
            || std::thread::current().name().unwrap_or("").to_string(),
            lower,
        );
        assert_eq!(outcome.as_deref(), Some("usb-test-job"));
        assert_eq!(*LOWERED_ON.lock().unwrap(), ["usb-test-job"]);
    }
}
