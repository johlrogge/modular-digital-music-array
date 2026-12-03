//! Work that must never get in the way of playback runs at the lowest priority there is (ADR-039
//! §5, slice 3b.3c).
//!
//! An import or a render reads, hashes and encodes for hours, and the node plays music meanwhile:
//! the work asks for the lowest CPU priority (nice 19) and the idle I/O class, so playback, the
//! library and the gateway always come first. Both are unprivileged (lowering is always allowed).
//! The I/O class is only honoured by some schedulers (BFQ, partly mq-deadline); where it is not,
//! it does no harm.
//!
//! Two ways to ask, which share the constants and the system calls:
//! - [`lower_this_thread`] lowers the calling thread. Both priorities are per thread, and a child
//!   (`flac`) or a scoped thread inherits them from the thread that starts it.
//! - [`lower_child`] has a child process start lowered, for a program started from a thread that
//!   is not (ffmpeg, which a library may run from any thread).

use std::process::Command;

/// `IOPRIO_WHO_PROCESS`: the id names a process or, with `0`, the calling thread.
#[cfg(target_os = "linux")]
const IOPRIO_WHO_PROCESS: libc::c_long = 1;
/// The I/O priority class shift, and the idle class (`IOPRIO_CLASS_IDLE`).
#[cfg(target_os = "linux")]
const IOPRIO_CLASS_SHIFT: libc::c_long = 13;
#[cfg(target_os = "linux")]
const IOPRIO_CLASS_IDLE: libc::c_long = 3;
/// What `ioprio_set` is given for the idle class.
#[cfg(target_os = "linux")]
const IOPRIO_IDLE: libc::c_long = IOPRIO_CLASS_IDLE << IOPRIO_CLASS_SHIFT;

/// The lowest CPU priority.
#[cfg(target_os = "linux")]
const NICE_LOWEST: libc::c_int = 19;

/// Lower the priority of the calling thread: nice 19, and the idle I/O class. A failure is a
/// warning, never an error: work at normal priority is slower for the others, not wrong.
///
/// Linux only: elsewhere this does nothing. The jobs that call it run on the Linux node; the
/// macOS command line only links the component.
#[cfg(not(target_os = "linux"))]
pub fn lower_this_thread() {}

/// Lower the priority of the calling thread: nice 19, and the idle I/O class. A failure is a
/// warning, never an error: work at normal priority is slower for the others, not wrong.
#[cfg(target_os = "linux")]
pub fn lower_this_thread() {
    // SAFETY: `gettid` takes no arguments and cannot fail.
    let tid = unsafe { libc::syscall(libc::SYS_gettid) } as libc::id_t;
    // SAFETY: `setpriority` takes integers only. On Linux `who` is a thread id for
    // `PRIO_PROCESS`, so this changes this thread and not the process.
    if unsafe { libc::setpriority(libc::PRIO_PROCESS, tid, NICE_LOWEST) } != 0 {
        tracing::warn!(
            error = %std::io::Error::last_os_error(),
            "cannot lower the CPU priority of the thread"
        );
    }
    // SAFETY: `ioprio_set` takes integers only; `who` 0 is the calling thread.
    let set = unsafe {
        libc::syscall(
            libc::SYS_ioprio_set,
            IOPRIO_WHO_PROCESS,
            0 as libc::c_long,
            IOPRIO_IDLE,
        )
    };
    if set != 0 {
        tracing::warn!(
            error = %std::io::Error::last_os_error(),
            "cannot lower the I/O priority of the thread"
        );
    }
}

/// Have `command`'s child start at nice 19 and in the idle I/O class.
///
/// Linux only: elsewhere this does nothing, as the child is only run on the Linux node.
#[cfg(not(target_os = "linux"))]
pub fn lower_child(_command: &mut Command) {}

/// Have `command`'s child start at nice 19 and in the idle I/O class. Lowering is always
/// allowed; a failure is ignored (there is nothing safe to do between fork and exec but carry
/// on, and the program at normal priority is slower for the others, not wrong).
#[cfg(target_os = "linux")]
pub fn lower_child(command: &mut Command) {
    use std::os::unix::process::CommandExt;

    // SAFETY: the closure runs in the forked child before exec, and makes only the raw
    // `setpriority` and `ioprio_set` system calls (no allocation, no locks, nothing but
    // integers), which is all that is safe there; `who` 0 is the calling process.
    unsafe {
        command.pre_exec(|| {
            libc::syscall(
                libc::SYS_setpriority,
                libc::PRIO_PROCESS as libc::c_long,
                0 as libc::c_long,
                libc::c_long::from(NICE_LOWEST),
            );
            libc::syscall(
                libc::SYS_ioprio_set,
                IOPRIO_WHO_PROCESS,
                0 as libc::c_long,
                IOPRIO_IDLE,
            );
            Ok(())
        });
    }
}

/// What the tests read back from the kernel (Linux only).
#[cfg(target_os = "linux")]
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
    pub fn ioprio() -> Option<libc::c_long> {
        // SAFETY: `ioprio_get` takes integers only; `who` 0 is the calling thread.
        let got =
            unsafe { libc::syscall(libc::SYS_ioprio_get, IOPRIO_WHO_PROCESS, 0 as libc::c_long) };
        (got >= 0).then_some(got)
    }

    /// The idle class, as `ioprio` reports it.
    pub const IDLE: libc::c_long = IOPRIO_IDLE;
}

#[cfg(all(test, target_os = "linux"))]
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

    /// What `nice` prints when it is started as `command` is: its own nice value.
    fn nice_of(mut command: Command) -> String {
        let output = command.output().expect("nice is on PATH");
        assert!(output.status.success());
        String::from_utf8(output.stdout).unwrap().trim().to_string()
    }

    #[test]
    fn a_lowered_child_starts_at_nice_19_and_an_ordinary_one_inherits_its_starters() {
        let mut lowered = Command::new("nice");
        lower_child(&mut lowered);
        assert_eq!(nice_of(lowered), "19");
        // Not assumed to be anything: whatever this thread is at, the ordinary child is too.
        assert_eq!(
            nice_of(Command::new("nice")),
            read::nice().to_string(),
            "the child of an unlowered command inherits"
        );
    }

    #[test]
    fn lowering_a_child_leaves_the_starting_thread_alone() {
        let before = read::nice();
        let mut lowered = Command::new("true");
        lower_child(&mut lowered);
        assert!(lowered.status().unwrap().success());
        assert_eq!(read::nice(), before);
    }
}
