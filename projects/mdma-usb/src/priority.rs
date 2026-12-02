//! The import thread works at the lowest priority there is (ADR-039 §5, slice 3b.3c).
//!
//! An import reads, hashes and encodes for hours, and the node plays music meanwhile: the thread
//! asks for the lowest CPU priority (nice 19) and the idle I/O class, so playback, the library and
//! the gateway always come first. Both are unprivileged (lowering is always allowed), both are per
//! thread, and a `flac` child inherits them from the thread that spawns it. The I/O class is only
//! honoured by some schedulers (BFQ, partly mq-deadline); where it is not, it does no harm.

/// `IOPRIO_WHO_PROCESS`: the id names a process or, with `0`, the calling thread.
const IOPRIO_WHO_PROCESS: libc::c_long = 1;
/// The I/O priority class shift, and the idle class (`IOPRIO_CLASS_IDLE`).
const IOPRIO_CLASS_SHIFT: libc::c_long = 13;
const IOPRIO_CLASS_IDLE: libc::c_long = 3;

/// The lowest CPU priority.
const NICE_LOWEST: libc::c_int = 19;

/// Lower the priority of the calling thread: nice 19, and the idle I/O class. A failure is a
/// warning, never an error: an import at normal priority is slower for the others, not wrong.
pub fn lower_this_thread() {
    // SAFETY: `gettid` takes no arguments and cannot fail.
    let tid = unsafe { libc::syscall(libc::SYS_gettid) } as libc::id_t;
    // SAFETY: `setpriority` takes integers only. On Linux `who` is a thread id for
    // `PRIO_PROCESS`, so this changes this thread and not the process.
    if unsafe { libc::setpriority(libc::PRIO_PROCESS, tid, NICE_LOWEST) } != 0 {
        tracing::warn!(
            error = %std::io::Error::last_os_error(),
            "cannot lower the CPU priority of the import thread"
        );
    }
    // SAFETY: `ioprio_set` takes integers only; `who` 0 is the calling thread.
    let set = unsafe {
        libc::syscall(
            libc::SYS_ioprio_set,
            IOPRIO_WHO_PROCESS,
            0 as libc::c_long,
            IOPRIO_CLASS_IDLE << IOPRIO_CLASS_SHIFT,
        )
    };
    if set != 0 {
        tracing::warn!(
            error = %std::io::Error::last_os_error(),
            "cannot lower the I/O priority of the import thread"
        );
    }
}

/// What the tests read back from the kernel.
#[cfg(test)]
pub mod read {
    use super::*;

    /// The nice value of the calling thread.
    pub fn nice() -> i32 {
        // SAFETY: `gettid` takes no arguments and cannot fail.
        let tid = unsafe { libc::syscall(libc::SYS_gettid) } as libc::id_t;
        // SAFETY: `getpriority` takes integers only. -1 is also a valid nice value, so errno is
        // cleared first and read after, as the man page says.
        unsafe {
            *libc::__errno_location() = 0;
            let nice = libc::getpriority(libc::PRIO_PROCESS, tid);
            assert_eq!(*libc::__errno_location(), 0, "getpriority failed");
            nice
        }
    }

    /// The I/O priority of the calling thread as the kernel packs it (`class << 13 | data`), or
    /// `None` if the kernel will not say (a sandbox that blocks the call).
    pub fn ioprio() -> Option<i64> {
        // SAFETY: `ioprio_get` takes integers only; `who` 0 is the calling thread.
        let got =
            unsafe { libc::syscall(libc::SYS_ioprio_get, IOPRIO_WHO_PROCESS, 0 as libc::c_long) };
        (got >= 0).then_some(got as i64)
    }

    /// The idle class, as `ioprio` reports it.
    pub const IDLE: i64 = IOPRIO_CLASS_IDLE << IOPRIO_CLASS_SHIFT;
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fresh thread, so that lowering it changes nothing for the other tests.
    fn on_a_new_thread<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> T {
        std::thread::spawn(work).join().unwrap()
    }

    #[test]
    fn the_thread_is_lowered_to_nice_19_and_the_idle_io_class() {
        let (nice, ioprio) = on_a_new_thread(|| {
            lower_this_thread();
            (read::nice(), read::ioprio())
        });
        assert_eq!(nice, 19);
        // Where the sandbox hides the I/O priority there is nothing to read back: the call that
        // sets it is still made (and its failure only warned).
        if let Some(ioprio) = ioprio {
            assert_eq!(ioprio, read::IDLE);
        }
    }

    #[test]
    fn lowering_one_thread_leaves_the_others_alone() {
        let before = read::nice();
        on_a_new_thread(lower_this_thread);
        assert_eq!(read::nice(), before);
    }

    #[test]
    fn a_thread_spawned_by_a_lowered_thread_is_nice_19_too() {
        // The checks of an encode run on scoped threads of the import thread.
        let nice = on_a_new_thread(|| {
            lower_this_thread();
            std::thread::scope(|scope| scope.spawn(read::nice).join().unwrap())
        });
        assert_eq!(nice, 19);
    }

    #[test]
    fn lowering_twice_is_fine() {
        let nice = on_a_new_thread(|| {
            lower_this_thread();
            lower_this_thread();
            read::nice()
        });
        assert_eq!(nice, 19);
    }
}
