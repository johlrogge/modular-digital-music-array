//! What `mdma recordings import` says, and how it follows an import (ADR-039 §8, slice 3b.3c).
//!
//! The import runs on the node for hours. The CLI starts it, then asks every two seconds how it
//! goes and says so. Everything that decides what is said is a pure function of the node's
//! status (`ImportProgress`, `ImportSummary`, `ImportError`), so it is tested by what it prints;
//! the speed and the time left are the CLI's own arithmetic over what it has seen of the byte
//! count, since the node reports bytes and not rates. The loop that polls takes its clock and its
//! sleeper from the caller: the tests move a number and never wait.

use crate::duration::Precision;
use color_eyre::Result;
use recordings_protocol::{
    DoneTake, ImportError, ImportProgress, ImportStatus, ImportSummary, Phase, StoredAs,
    TakeFailure,
};
use std::time::Duration;
use storage_primitives::ByteSize;

/// How often the node is asked how the import goes.
pub(crate) const POLL_INTERVAL: Duration = Duration::from_secs(2);

/// A copy that is not on a terminal says how far it is at most this often.
const QUIET_REPEAT: Duration = Duration::from_secs(30);

/// What is said when the user lets go of an import that goes on.
pub(crate) const DETACHED: &str =
    "Detached: the import continues on the node; mdma recordings import --status";

fn plural(count: usize, noun: &str) -> String {
    let s = if count == 1 { "" } else { "s" };
    format!("{count} {noun}{s}")
}

/// A speed, as a size a second: `9 MB/s`.
pub(crate) fn rate_text(bytes_per_second: f64) -> String {
    format!("{}/s", ByteSize::new(bytes_per_second as u64))
}

/// A time left or taken: `1h58m`, `12m05s`, `42s`.
fn duration_text(seconds: u64) -> String {
    crate::duration::duration_text(seconds, Precision::Minutes)
}

/// The plan, said once it is known.
pub(crate) fn header_line(progress: &ImportProgress) -> String {
    format!(
        "Importing from {}: {} ({}), {} already imported",
        progress.device_name,
        plural(progress.takes_new, "new take"),
        progress.bytes_total,
        progress.takes_known,
    )
}

/// Whether the node has made its plan: a status before that has nothing to say of the takes.
fn has_plan(progress: &ImportProgress) -> bool {
    progress.takes_new + progress.takes_known > 0 || progress.bytes_total.bytes() > 0
}

/// What identifies the line a take's progress is on: the same line is rewritten on a terminal as
/// long as it is the same take in the same phase.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct LiveKey {
    number: usize,
    phase: &'static str,
}

/// The line for the take being worked on: `[ 3/25] 260314_0099.wav  copying 812 MB / 2.1 GB
/// 20 MB/s  ETA 1h58m`. The speed is that of the copying (the card's speed), the time left is
/// that of the whole import (what is left at the speed it has had so far, the encoding of each
/// take between the copies included), both from `speeds` and left out while there are none.
pub(crate) fn take_line(
    progress: &ImportProgress,
    speeds: Option<Speeds>,
) -> Option<(LiveKey, String)> {
    let current = progress.current.as_ref()?;
    let width = progress.takes_new.to_string().len();
    let (phase, doing) = match &current.phase {
        Phase::Copying { done, total } => {
            let mut text = format!("copying {done} / {total}");
            if let Some(speeds) = speeds.filter(|s| s.copying > 0.0 && s.overall > 0.0) {
                let left = progress
                    .bytes_total
                    .bytes()
                    .saturating_sub(progress.bytes_done.bytes());
                text.push_str(&format!(
                    "  {}  ETA {}",
                    rate_text(speeds.copying),
                    duration_text((left as f64 / speeds.overall) as u64)
                ));
            }
            ("copying", text)
        }
        Phase::Encoding => ("encoding", "encoding".to_string()),
        Phase::Verifying => ("verifying", "verifying".to_string()),
        Phase::Storing => ("storing", "storing".to_string()),
    };
    Some((
        LiveKey {
            number: current.number,
            phase,
        },
        format!(
            "[{:>width$}/{}] {}  {doing}",
            current.number, progress.takes_new, current.name
        ),
    ))
}

/// The line for a take that was completed: `stored 260302_0090.wav  FLAC 1.3 GB  5m31s`.
pub(crate) fn stored_line(done: &DoneTake) -> String {
    let kind = match done.stored {
        StoredAs::Flac => "FLAC",
        StoredAs::Wav => "WAV",
    };
    format!(
        "stored {}  {kind} {}  {}",
        done.name,
        done.bytes,
        duration_text(done.seconds)
    )
}

/// The stored line for the latest of `new` takes done since the last look: the others are only
/// counted, since the node tells of the last one.
fn new_takes_line(latest: &DoneTake, new: usize) -> String {
    match new {
        0 | 1 => stored_line(latest),
        more => format!("{} (and {} more)", stored_line(latest), more - 1),
    }
}

fn failure_lines(failed: &[TakeFailure]) -> Vec<String> {
    let mut lines = Vec::new();
    if !failed.is_empty() {
        lines.push(format!(
            "{} could not be imported (run the command again to retry):",
            plural(failed.len(), "take")
        ));
        lines.extend(
            failed
                .iter()
                .map(|failure| format!("  {}: {}", failure.name, failure.cause)),
        );
    }
    lines
}

/// How an import that ended well ended.
pub(crate) fn summary_lines(summary: &ImportSummary) -> Vec<String> {
    let mut lines = Vec::new();
    if summary.takes_done == 0 && summary.failed.is_empty() {
        lines.push(format!(
            "Nothing new to import from {} ({} already imported)",
            summary.device_name,
            plural(summary.takes_known, "take")
        ));
    } else {
        let elapsed = (summary.finished_at - summary.started_at)
            .num_seconds()
            .max(0);
        lines.push(format!(
            "Imported {} ({}) from {} in {}",
            plural(summary.takes_done, "take"),
            summary.bytes_done,
            summary.device_name,
            duration_text(elapsed as u64)
        ));
        lines.push(format!("{} already imported", summary.takes_known));
    }
    lines.extend(failure_lines(&summary.failed));
    if !summary.conflicts.is_empty() {
        lines.push(format!(
            "{} left alone, its takes are in several recordings:",
            plural(summary.conflicts.len(), "recording")
        ));
        for conflict in &summary.conflicts {
            let ids: Vec<String> = conflict
                .recordings
                .iter()
                .map(|id| id.to_string().chars().take(8).collect())
                .collect();
            lines.push(format!(
                "  {} is in {} ({})",
                conflict.first_part,
                plural(conflict.recordings.len(), "recording"),
                ids.join(", ")
            ));
        }
    }
    lines
}

fn done_of(progress: &ImportProgress) -> String {
    format!(
        "{} of {}",
        progress.takes_done,
        plural(progress.takes_new, "take")
    )
}

/// How an import that was stopped ended.
pub(crate) fn stopped_lines(progress: &ImportProgress) -> Vec<String> {
    let mut lines = vec![format!(
        "Import stopped after {}; run the command again to continue",
        done_of(progress)
    )];
    lines.extend(failure_lines(&progress.failed));
    lines
}

/// How an import that failed ended, and what is left to do.
pub(crate) fn failed_lines(error: &ImportError, progress: Option<&ImportProgress>) -> Vec<String> {
    let mut lines = vec![format!("Import failed: {error}")];
    if let Some(progress) = progress.filter(|progress| progress.takes_done > 0) {
        lines.push(format!(
            "{} imported before it stopped; run the command again to continue",
            done_of(progress)
        ));
    }
    if let Some(progress) = progress {
        lines.extend(failure_lines(&progress.failed));
    }
    lines
}

/// What `--status` prints: the node's answer once, with no rate (one look cannot tell a speed).
pub(crate) fn status_lines(status: &ImportStatus) -> Vec<String> {
    match status {
        ImportStatus::Idle => vec!["No import has run on the node since it started".to_string()],
        ImportStatus::Running(progress) => {
            let mut lines = vec!["An import is running".to_string()];
            if has_plan(progress) {
                lines.push(header_line(progress));
                lines.push(format!("{} done", done_of(progress)));
            }
            lines.extend(take_line(progress, None).map(|(_, text)| text));
            lines
        }
        ImportStatus::Finished(summary) => summary_lines(summary),
        ImportStatus::Stopped(progress) => stopped_lines(progress),
        ImportStatus::Failed { error, progress } => failed_lines(error, progress.as_ref()),
    }
}

// ---------------------------------------------------------------------------------------------
// The speed

/// What time it is, as a count since something fixed. Only differences matter.
pub(crate) trait Clock {
    fn now(&self) -> Duration;
}

/// Waits between two looks at the node.
pub(crate) trait Sleeper {
    /// Wait for `interval`. False if the user let go of the import in the meantime.
    fn sleep(&mut self, interval: Duration) -> bool;
}

/// Two speeds of an import, in bytes a second.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Speeds {
    /// How fast the card is read: the bytes copied over the time spent copying, and nothing else.
    pub copying: f64,
    /// How fast the import as a whole goes: bytes copied over all the time since the first look,
    /// the encoding and storing of each take between the copies included.
    pub overall: f64,
}

/// What was seen at one look at the node.
#[derive(Clone, Copy)]
struct Look {
    at: Duration,
    bytes: u64,
    /// The number of the take being copied, if one was.
    copying: Option<usize>,
}

/// The speeds of an import, from what this command has seen of its byte count: averages, which are
/// steady enough to give a time left that does not jump.
///
/// The byte count only grows while a take is copied, and a take is encoded and stored for
/// longer than it takes to copy: bytes over the time since the first look is the speed of the
/// import as a whole (right for the time left), but no speed of the card. That is bytes over the
/// time between two looks that both found the node copying the same take, and only those (between
/// two takes the node encoded, and the first of the next is not known to have started with the
/// look).
#[derive(Default)]
pub(crate) struct Rate {
    first: Option<Look>,
    last: Option<Look>,
    copied: u64,
    copy_time: Duration,
}

impl Rate {
    /// Note that `bytes_done` bytes were copied at `now`, and that the node was copying take
    /// number `copying` (or no take), and say the speeds so far once there are two looks to tell
    /// them from. A count that went down is another import: the speeds start again.
    pub(crate) fn observe(
        &mut self,
        now: Duration,
        bytes_done: u64,
        copying: Option<usize>,
    ) -> Option<Speeds> {
        let look = Look {
            at: now,
            bytes: bytes_done,
            copying,
        };
        let (first, last) = match (self.first, self.last) {
            (Some(first), Some(last)) if bytes_done >= first.bytes => (first, last),
            _ => {
                *self = Self {
                    first: Some(look),
                    last: Some(look),
                    ..Self::default()
                };
                return None;
            }
        };
        let same_take = copying.is_some() && copying == last.copying;
        if same_take && now > last.at && bytes_done > last.bytes {
            self.copied += bytes_done - last.bytes;
            self.copy_time += now - last.at;
        }
        self.last = Some(look);
        let overall = (now > first.at && bytes_done > first.bytes)
            .then(|| (bytes_done - first.bytes) as f64 / (now - first.at).as_secs_f64())?;
        let copying = (!self.copy_time.is_zero())
            .then(|| self.copied as f64 / self.copy_time.as_secs_f64())?;
        Some(Speeds { copying, overall })
    }
}

// ---------------------------------------------------------------------------------------------
// What is written

/// One thing for the terminal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Output {
    /// A line that stays.
    Line(String),
    /// The line of the take being worked on: rewritten on a terminal, said now and then
    /// otherwise.
    Live { key: LiveKey, text: String },
}

/// Turns [`Output`] into the bytes to write.
pub(crate) struct Terminal {
    tty: bool,
    /// The live line that is on screen, and when it was said.
    last: Option<(LiveKey, Duration)>,
    /// A live line is on screen without its newline.
    open: bool,
}

impl Terminal {
    pub(crate) fn new(tty: bool) -> Self {
        Self {
            tty,
            last: None,
            open: false,
        }
    }

    /// What to write for `output`, at `now`.
    pub(crate) fn render(&mut self, output: &Output, now: Duration) -> String {
        match output {
            Output::Line(text) => {
                let lead = if std::mem::take(&mut self.open) {
                    "\n"
                } else {
                    ""
                };
                self.last = None;
                format!("{lead}{text}\n")
            }
            Output::Live { key, text } if self.tty => {
                let same = self.last.is_some_and(|(last, _)| last == *key);
                let lead = if self.open && !same { "\n" } else { "" };
                self.last = Some((*key, now));
                self.open = true;
                format!("{lead}\r\x1b[K{text}")
            }
            Output::Live { key, text } => {
                let quiet = self.last.is_some_and(|(last, at)| {
                    last == *key && now.saturating_sub(at) < QUIET_REPEAT
                });
                if quiet {
                    return String::new();
                }
                self.last = Some((*key, now));
                format!("{text}\n")
            }
        }
    }

    /// What ends the output: the newline a live line on screen still lacks.
    pub(crate) fn finish(&mut self) -> String {
        if std::mem::take(&mut self.open) {
            "\n".to_string()
        } else {
            String::new()
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Following

/// How following an import ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Followed {
    Finished,
    Stopped,
    /// The user let go; the import goes on.
    Detached,
    /// The import failed, or is no longer there to follow.
    Failed,
}

/// Say how the import goes until it ends, asking `ask` for its status every [`POLL_INTERVAL`].
/// `first` is the status the start was answered with.
pub(crate) fn follow(
    first: ImportStatus,
    ask: &mut dyn FnMut() -> Result<ImportStatus>,
    clock: &dyn Clock,
    sleeper: &mut dyn Sleeper,
    out: &mut dyn FnMut(Output),
) -> Result<Followed> {
    let mut rate = Rate::default();
    let mut header_said = false;
    // How many takes were done at the last look: what is new since then is said once.
    let mut takes_seen: Option<usize> = None;
    let mut say_new = |takes_done: usize, last: Option<&DoneTake>, out: &mut dyn FnMut(Output)| {
        if let (Some(seen), Some(done)) = (takes_seen, last) {
            if takes_done > seen {
                out(Output::Line(new_takes_line(done, takes_done - seen)));
            }
        }
        takes_seen = Some(takes_done);
    };
    let mut status = first;
    loop {
        match &status {
            ImportStatus::Running(progress) => {
                if !header_said && has_plan(progress) {
                    header_said = true;
                    out(Output::Line(header_line(progress)));
                }
                say_new(progress.takes_done, progress.last_done.as_ref(), out);
                let copying = progress
                    .current
                    .as_ref()
                    .filter(|c| matches!(c.phase, Phase::Copying { .. }))
                    .map(|c| c.number);
                let speeds = rate.observe(clock.now(), progress.bytes_done.bytes(), copying);
                if let Some((key, text)) = take_line(progress, speeds) {
                    out(Output::Live { key, text });
                }
            }
            ImportStatus::Finished(summary) => {
                say_new(summary.takes_done, summary.last_done.as_ref(), out);
                summary_lines(summary)
                    .into_iter()
                    .for_each(|l| out(Output::Line(l)));
                return Ok(Followed::Finished);
            }
            ImportStatus::Stopped(progress) => {
                say_new(progress.takes_done, progress.last_done.as_ref(), out);
                stopped_lines(progress)
                    .into_iter()
                    .for_each(|l| out(Output::Line(l)));
                return Ok(Followed::Stopped);
            }
            ImportStatus::Failed { error, progress } => {
                if let Some(progress) = progress {
                    say_new(progress.takes_done, progress.last_done.as_ref(), out);
                }
                failed_lines(error, progress.as_ref())
                    .into_iter()
                    .for_each(|l| out(Output::Line(l)));
                return Ok(Followed::Failed);
            }
            ImportStatus::Idle => {
                out(Output::Line(
                    "The node has no import running any more (was it restarted?); run the command again to resume".to_string(),
                ));
                return Ok(Followed::Failed);
            }
        }
        if !sleeper.sleep(POLL_INTERVAL) {
            out(Output::Line(DETACHED.to_string()));
            return Ok(Followed::Detached);
        }
        status = ask()?;
    }
}

/// A clock and a sleeper that move a number and never wait.
#[cfg(test)]
pub(crate) mod testing {
    use super::{Clock, Sleeper};
    use std::cell::Cell;
    use std::time::Duration;

    /// Seconds, moved by [`FakeSleeper`].
    pub(crate) struct FakeClock(pub Cell<u64>);

    impl Clock for FakeClock {
        fn now(&self) -> Duration {
            Duration::from_secs(self.0.get())
        }
    }

    /// Moves the clock by the interval, and lets go after `patience` sleeps.
    pub(crate) struct FakeSleeper<'a> {
        pub clock: &'a FakeClock,
        pub patience: usize,
        pub slept: Vec<Duration>,
    }

    impl<'a> FakeSleeper<'a> {
        pub(crate) fn new(clock: &'a FakeClock, patience: usize) -> Self {
            Self {
                clock,
                patience,
                slept: Vec::new(),
            }
        }
    }

    impl Sleeper for FakeSleeper<'_> {
        fn sleep(&mut self, interval: Duration) -> bool {
            self.slept.push(interval);
            self.clock.0.set(self.clock.0.get() + interval.as_secs());
            self.patience = self.patience.saturating_sub(1);
            self.patience > 0
        }
    }
}

#[cfg(test)]
mod tests {
    use super::testing::{FakeClock, FakeSleeper};
    use super::*;
    use pretty_assertions::assert_eq;
    use recordings_protocol::{ChainConflict, CurrentTake, DeviceId};
    use std::cell::{Cell, RefCell};
    use std::collections::VecDeque;
    use storage_primitives::ByteSize;

    fn device() -> DeviceId {
        "5b1ce000-0000-4000-8000-000020261201".parse().unwrap()
    }

    fn progress(current: Option<CurrentTake>) -> ImportProgress {
        ImportProgress {
            device: device(),
            device_name: "DR-40X".into(),
            takes_new: 25,
            takes_known: 116,
            takes_done: 2,
            bytes_total: ByteSize::new(52_100_000_000),
            bytes_done: ByteSize::new(4_000_000_000),
            current,
            finishing: None,
            failed: vec![],
            started_at: "2026-12-02T10:00:00Z".parse().unwrap(),
            last_done: None,
        }
    }

    fn copying(number: usize, done: u64, total: u64) -> CurrentTake {
        CurrentTake {
            number,
            name: "260314_0099.wav".into(),
            phase: Phase::Copying {
                done: ByteSize::new(done),
                total: ByteSize::new(total),
            },
            bytes: None,
        }
    }

    fn phase(number: usize, phase: Phase) -> CurrentTake {
        CurrentTake {
            number,
            name: "260314_0099.wav".into(),
            phase,
            bytes: None,
        }
    }

    fn summary() -> ImportSummary {
        ImportSummary {
            device: device(),
            device_name: "DR-40X".into(),
            takes_done: 25,
            takes_known: 116,
            bytes_done: ByteSize::new(52_100_000_000),
            failed: vec![],
            conflicts: vec![],
            started_at: "2026-12-02T10:00:00Z".parse().unwrap(),
            finished_at: "2026-12-02T11:58:10Z".parse().unwrap(),
            last_done: None,
        }
    }

    /// A recording id that starts with `first` (eight hex digits).
    fn id(first: u32) -> music_primitives::RecordingId {
        music_primitives::RecordingId::new(uuid::Uuid::from_u128(u128::from(first) << 96))
    }

    #[test]
    fn a_speed_is_a_byte_size_a_second_and_a_time_drops_seconds_from_an_hour() {
        // The sizes are `ByteSize`'s own: whole megabytes, a decimal from gigabytes.
        assert_eq!(rate_text(9_800_000.0), "9 MB/s");
        assert_eq!(rate_text(1_500_000_000.0), "1.5 GB/s");
        assert_eq!(duration_text(725), "12m05s");
        assert_eq!(duration_text(7_090), "1h58m");
    }

    #[test]
    fn the_header_says_what_will_be_done_and_what_is_already() {
        assert_eq!(
            header_line(&progress(None)),
            "Importing from DR-40X: 25 new takes (52.1 GB), 116 already imported"
        );
        let mut one = progress(None);
        one.takes_new = 1;
        assert!(
            header_line(&one).contains("1 new take ("),
            "{}",
            header_line(&one)
        );
    }

    #[test]
    fn a_take_that_is_being_copied_says_how_far_and_how_fast() {
        let p = progress(Some(copying(3, 812_000_000, 2_100_000_000)));
        let same = |speed| Speeds {
            copying: speed,
            overall: speed,
        };
        let (_, line) = take_line(&p, Some(same(9_800_000.0))).unwrap();
        // 48.1 GB left at 9.8 MB/s.
        assert_eq!(
            line,
            "[ 3/25] 260314_0099.wav  copying 812 MB / 2.1 GB  9 MB/s  ETA 1h21m"
        );
        // No speed yet: only how far.
        let (_, line) = take_line(&p, None).unwrap();
        assert_eq!(line, "[ 3/25] 260314_0099.wav  copying 812 MB / 2.1 GB");
        // A speed of nothing is no speed.
        let (_, line) = take_line(&p, Some(same(0.0))).unwrap();
        assert_eq!(line, "[ 3/25] 260314_0099.wav  copying 812 MB / 2.1 GB");
    }

    #[test]
    fn the_speed_shown_is_the_copy_speed_and_the_time_left_is_the_whole_imports() {
        let p = progress(Some(copying(3, 812_000_000, 2_100_000_000)));
        let speeds = Speeds {
            copying: 20_400_000.0,
            overall: 7_000_000.0,
        };
        // 48.1 GB left at the 7 MB/s the import goes at, the encoding between copies included.
        let (_, line) = take_line(&p, Some(speeds)).unwrap();
        assert_eq!(
            line,
            "[ 3/25] 260314_0099.wav  copying 812 MB / 2.1 GB  20 MB/s  ETA 1h54m"
        );
    }

    #[test]
    fn the_other_phases_are_one_word_and_the_number_is_as_wide_as_the_count() {
        for (current, word) in [
            (phase(3, Phase::Encoding), "encoding"),
            (phase(3, Phase::Verifying), "verifying"),
            (phase(3, Phase::Storing), "storing"),
        ] {
            let speeds = Speeds {
                copying: 1.0,
                overall: 1.0,
            };
            let (_, line) = take_line(&progress(Some(current)), Some(speeds)).unwrap();
            assert_eq!(line, format!("[ 3/25] 260314_0099.wav  {word}"));
        }
        let mut few = progress(Some(phase(7, Phase::Storing)));
        few.takes_new = 9;
        assert_eq!(
            take_line(&few, None).unwrap().1,
            "[7/9] 260314_0099.wav  storing"
        );
        assert_eq!(take_line(&progress(None), None), None);
    }

    #[test]
    fn a_summary_says_what_was_imported_and_how_long_it_took() {
        assert_eq!(
            summary_lines(&summary()),
            [
                "Imported 25 takes (52.1 GB) from DR-40X in 1h58m",
                "116 already imported",
            ]
        );
        let mut none = summary();
        none.takes_done = 0;
        none.bytes_done = ByteSize::new(0);
        assert_eq!(
            summary_lines(&none),
            ["Nothing new to import from DR-40X (116 takes already imported)"]
        );
    }

    #[test]
    fn a_summary_names_the_takes_that_failed_and_the_recordings_in_conflict() {
        let mut s = summary();
        s.takes_done = 23;
        s.failed = vec![TakeFailure {
            name: "260314_0100.wav".into(),
            cause: "the file changed on the card after it was listed".into(),
        }];
        s.conflicts = vec![ChainConflict {
            first_part: "260314_0098.wav".into(),
            recordings: vec![id(0x5ec0_d1d0), id(0x5ec0_d1d1)],
        }];
        assert_eq!(
            summary_lines(&s),
            [
                "Imported 23 takes (52.1 GB) from DR-40X in 1h58m",
                "116 already imported",
                "1 take could not be imported (run the command again to retry):",
                "  260314_0100.wav: the file changed on the card after it was listed",
                "1 recording left alone, its takes are in several recordings:",
                "  260314_0098.wav is in 2 recordings (5ec0d1d0, 5ec0d1d1)",
            ]
        );
    }

    #[test]
    fn a_stop_and_a_failure_say_how_far_it_got_and_what_to_do() {
        assert_eq!(
            stopped_lines(&progress(None)),
            ["Import stopped after 2 of 25 takes; run the command again to continue"]
        );
        assert_eq!(
            failed_lines(&ImportError::CardRemoved, Some(&progress(None))),
            [
                "Import failed: the card was taken out",
                "2 of 25 takes imported before it stopped; run the command again to continue",
            ]
        );
        let mut none_done = progress(None);
        none_done.takes_done = 0;
        assert_eq!(
            failed_lines(&ImportError::NoRecorderAttached, Some(&none_done)),
            ["Import failed: no recorder's card is attached"]
        );
        assert_eq!(
            failed_lines(&ImportError::AlreadyRunning, None),
            ["Import failed: an import is already running"]
        );
    }

    #[test]
    fn status_says_what_the_node_answered_once() {
        assert_eq!(
            status_lines(&ImportStatus::Idle),
            ["No import has run on the node since it started"]
        );
        assert_eq!(
            status_lines(&ImportStatus::Running(progress(Some(copying(
                3,
                812_000_000,
                2_100_000_000
            ))))),
            [
                "An import is running",
                "Importing from DR-40X: 25 new takes (52.1 GB), 116 already imported",
                "2 of 25 takes done",
                "[ 3/25] 260314_0099.wav  copying 812 MB / 2.1 GB",
            ]
        );
        // Before the node has made its plan there is nothing to say of takes.
        let mut starting = progress(None);
        starting.takes_new = 0;
        starting.takes_known = 0;
        starting.bytes_total = ByteSize::new(0);
        assert_eq!(
            status_lines(&ImportStatus::Running(starting)),
            ["An import is running"]
        );
        assert_eq!(status_lines(&ImportStatus::Finished(summary())).len(), 2);
    }

    // -----------------------------------------------------------------------------------------
    // The speed

    #[test]
    fn the_speeds_are_what_was_copied_between_the_looks() {
        let mut rate = Rate::default();
        let at = |s| Duration::from_secs(s);
        let speeds = |copying, overall| Some(Speeds { copying, overall });
        let take = Some(1);
        assert_eq!(
            rate.observe(at(0), 1_000, take),
            None,
            "one look is no speed"
        );
        assert_eq!(rate.observe(at(0), 2_000, take), None, "no time has passed");
        assert_eq!(rate.observe(at(2), 2_000, take), None, "nothing was copied");
        // 20 000 bytes in the 2 s since the last look, 21 000 in the 4 s since the first.
        assert_eq!(rate.observe(at(4), 22_000, take), speeds(10_000.0, 5_250.0));
        assert_eq!(
            rate.observe(at(10), 82_000, take),
            speeds(10_000.0, 8_100.0)
        );
        // Another import: the byte count starts again, and so do the speeds.
        assert_eq!(rate.observe(at(12), 500, take), None);
        assert_eq!(
            rate.observe(at(14), 20_500, take),
            speeds(10_000.0, 10_000.0)
        );
    }

    #[test]
    fn the_copy_speed_leaves_out_the_time_between_copies() {
        // 20 000 bytes a second while copying: 10 s of it, then 20 s of encoding and storing
        // (the byte count stands still), then 10 s more of copying.
        let mut rate = Rate::default();
        let at = |s| Duration::from_secs(s);
        assert_eq!(rate.observe(at(0), 0, Some(1)), None);
        let ten = rate.observe(at(10), 200_000, Some(1)).unwrap();
        assert_eq!((ten.copying, ten.overall), (20_000.0, 20_000.0));
        rate.observe(at(20), 200_000, None);
        let encoding = rate.observe(at(30), 200_000, None).unwrap();
        assert_eq!(encoding.copying, 20_000.0, "the copy speed does not sink");
        // 200 000 bytes in 30 s of the import so far.
        assert_eq!(encoding.overall, 200_000.0 / 30.0);
        rate.observe(at(31), 200_000, Some(2));
        let more = rate.observe(at(40), 380_000, Some(2)).unwrap();
        assert_eq!(more.copying, 20_000.0);
        // 380 000 bytes in the 40 s since the first look.
        assert_eq!(more.overall, 9_500.0);
    }

    #[test]
    fn a_look_between_a_copy_and_the_work_after_it_does_not_count_as_copying() {
        // The copy ended somewhere between the two looks: the time up to the end of the copy is
        // not known, so the interval is no sample of the card's speed.
        let mut rate = Rate::default();
        let at = |s| Duration::from_secs(s);
        rate.observe(at(0), 0, Some(1));
        rate.observe(at(2), 40_000, Some(1));
        let after = rate.observe(at(12), 60_000, None).unwrap();
        assert_eq!(after.copying, 20_000.0);
    }

    #[test]
    fn two_looks_at_different_takes_are_no_sample_of_the_copy_speed() {
        // Take 1 ended and take 2 began between the polls (the encoding of 1 was not seen):
        // 20 000 bytes in 12 s says nothing of the card, which is 20 000 a second.
        let mut rate = Rate::default();
        let at = |s| Duration::from_secs(s);
        rate.observe(at(0), 0, Some(1));
        rate.observe(at(2), 40_000, Some(1));
        let across = rate.observe(at(14), 60_000, Some(2)).unwrap();
        assert_eq!(across.copying, 20_000.0);
        // The next look at take 2 is a sample again.
        let next = rate.observe(at(16), 100_000, Some(2)).unwrap();
        assert_eq!(next.copying, 20_000.0);
        assert_eq!(next.overall, 100_000.0 / 16.0);
    }

    // -----------------------------------------------------------------------------------------
    // The terminal

    fn key(number: usize) -> LiveKey {
        LiveKey {
            number,
            phase: "copying",
        }
    }

    fn live(number: usize, text: &str) -> Output {
        Output::Live {
            key: key(number),
            text: text.into(),
        }
    }

    #[test]
    fn on_a_terminal_a_take_rewrites_its_line_and_the_next_take_starts_a_new_one() {
        let mut terminal = Terminal::new(true);
        let at = |s| Duration::from_secs(s);
        assert_eq!(
            terminal.render(&Output::Line("header".into()), at(0)),
            "header\n"
        );
        assert_eq!(terminal.render(&live(1, "a"), at(0)), "\r\x1b[Ka");
        assert_eq!(terminal.render(&live(1, "b"), at(2)), "\r\x1b[Kb");
        assert_eq!(terminal.render(&live(2, "c"), at(4)), "\n\r\x1b[Kc");
        // A permanent line starts on its own line.
        assert_eq!(
            terminal.render(&Output::Line("done".into()), at(6)),
            "\ndone\n"
        );
        assert_eq!(terminal.finish(), "");
        terminal.render(&live(3, "d"), at(8));
        assert_eq!(terminal.finish(), "\n");
        assert_eq!(terminal.finish(), "");
    }

    #[test]
    fn off_a_terminal_a_take_is_said_when_it_changes_and_not_more_than_twice_a_minute() {
        let mut terminal = Terminal::new(false);
        let at = |s| Duration::from_secs(s);
        assert_eq!(terminal.render(&live(1, "a"), at(0)), "a\n");
        assert_eq!(terminal.render(&live(1, "b"), at(2)), "");
        assert_eq!(terminal.render(&live(1, "c"), at(29)), "");
        assert_eq!(terminal.render(&live(1, "d"), at(30)), "d\n");
        assert_eq!(terminal.render(&live(2, "e"), at(32)), "e\n");
        assert_eq!(
            terminal.render(&Output::Line("done".into()), at(34)),
            "done\n"
        );
        assert_eq!(terminal.finish(), "");
    }

    // -----------------------------------------------------------------------------------------
    // Following

    fn copying_status(number: usize, bytes_done: u64, take_done: u64) -> ImportStatus {
        let mut p = progress(Some(copying(number, take_done, 2_000_000_000)));
        p.bytes_done = ByteSize::new(bytes_done);
        ImportStatus::Running(p)
    }

    /// Follow `statuses` (the first is what the start answered) with a patient user, and say
    /// what was output.
    fn followed(
        statuses: Vec<ImportStatus>,
        patience: usize,
    ) -> (Followed, Vec<Output>, Vec<Duration>, usize) {
        let clock = FakeClock(Cell::new(0));
        let mut sleeper = FakeSleeper::new(&clock, patience);
        let mut queue: VecDeque<ImportStatus> = statuses.into();
        let first = queue.pop_front().unwrap();
        let asked = Cell::new(0);
        let queue = RefCell::new(queue);
        let mut ask = || {
            asked.set(asked.get() + 1);
            Ok(queue
                .borrow_mut()
                .pop_front()
                .expect("asked for more than there is"))
        };
        let mut outputs = Vec::new();
        let how = follow(first, &mut ask, &clock, &mut sleeper, &mut |o| {
            outputs.push(o)
        })
        .unwrap();
        (how, outputs, sleeper.slept, asked.get())
    }

    #[test]
    fn following_says_the_plan_once_the_progress_with_a_speed_and_the_summary() {
        let mut starting = progress(None);
        starting.takes_new = 0;
        starting.takes_known = 0;
        starting.bytes_total = ByteSize::new(0);
        starting.bytes_done = ByteSize::new(0);
        let (how, outputs, slept, asked) = followed(
            vec![
                ImportStatus::Running(starting),
                copying_status(1, 0, 0),
                copying_status(1, 20_000_000, 20_000_000),
                copying_status(1, 40_000_000, 40_000_000),
                ImportStatus::Finished(summary()),
            ],
            100,
        );
        assert_eq!(how, Followed::Finished);
        assert_eq!(asked, 4);
        assert_eq!(slept, vec![POLL_INTERVAL; 4]);
        let text = |o: &Output| match o {
            Output::Line(text) | Output::Live { text, .. } => text.clone(),
        };
        let lines: Vec<String> = outputs.iter().map(text).collect();
        assert_eq!(
            lines,
            [
                // Nothing of the takes before the node has a plan.
                "Importing from DR-40X: 25 new takes (52.1 GB), 116 already imported",
                "[ 1/25] 260314_0099.wav  copying 0 bytes / 2.0 GB",
                // The first look (nothing copied, not yet copying) was at 0 s, the first of the
                // copy at 2 s: the copy goes at 20 MB in 2 s, 10 MB/s. The time left is that of
                // the import so far: 20 MB in 4 s is 5 MB/s, and 40 MB in 6 s is 6.7 MB/s, so
                // it shrinks as the average climbs.
                "[ 1/25] 260314_0099.wav  copying 20 MB / 2.0 GB  10 MB/s  ETA 2h53m",
                "[ 1/25] 260314_0099.wav  copying 40 MB / 2.0 GB  10 MB/s  ETA 2h10m",
                "Imported 25 takes (52.1 GB) from DR-40X in 1h58m",
                "116 already imported",
            ]
        );
        assert!(matches!(outputs[0], Output::Line(_)));
        assert!(matches!(outputs[1], Output::Live { .. }));
    }

    fn done_take(name: &str, stored: StoredAs, bytes: u64, seconds: u64) -> DoneTake {
        DoneTake {
            name: name.into(),
            stored,
            bytes: ByteSize::new(bytes),
            seconds,
            finish_seconds: None,
            budget: None,
        }
    }

    #[test]
    fn a_completed_take_says_what_it_became_how_big_and_how_long_it_took() {
        assert_eq!(
            stored_line(&done_take(
                "260302_0090.wav",
                StoredAs::Flac,
                1_300_000_000,
                331
            )),
            "stored 260302_0090.wav  FLAC 1.3 GB  5m31s"
        );
        assert_eq!(
            stored_line(&done_take("260302_0091.wav", StoredAs::Wav, 52_000_000, 9)),
            "stored 260302_0091.wav  WAV 52 MB  9s"
        );
    }

    /// A running status with `takes_done` takes done, the last of which is `last`.
    fn running_with(takes_done: usize, last: Option<DoneTake>) -> ImportStatus {
        let mut p = progress(None);
        p.takes_done = takes_done;
        p.last_done = last;
        ImportStatus::Running(p)
    }

    #[test]
    fn following_says_a_stored_line_each_time_the_count_of_done_takes_grows() {
        let first = done_take("260302_0090.wav", StoredAs::Flac, 1_300_000_000, 331);
        let second = done_take("260302_0091.wav", StoredAs::Wav, 52_000_000, 9);
        let (_, outputs, _, _) = followed(
            vec![
                // Already two done when the following began: nothing new to say of them.
                running_with(2, Some(done_take("260302_0089.wav", StoredAs::Flac, 1, 1))),
                running_with(2, Some(done_take("260302_0089.wav", StoredAs::Flac, 1, 1))),
                running_with(3, Some(first)),
                running_with(3, None),
                running_with(4, Some(second)),
                ImportStatus::Finished(summary()),
            ],
            100,
        );
        let said: Vec<String> = outputs
            .iter()
            .filter_map(|o| match o {
                Output::Line(text) if text.starts_with("stored ") => Some(text.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(
            said,
            [
                "stored 260302_0090.wav  FLAC 1.3 GB  5m31s",
                "stored 260302_0091.wav  WAV 52 MB  9s",
            ]
        );
    }

    /// The lines said, in order, whatever kind they are.
    fn said_lines(outputs: &[Output]) -> Vec<String> {
        outputs
            .iter()
            .map(|o| match o {
                Output::Line(text) | Output::Live { text, .. } => text.clone(),
            })
            .collect()
    }

    fn stored_lines(outputs: &[Output]) -> Vec<String> {
        said_lines(outputs)
            .into_iter()
            .filter(|text| text.starts_with("stored "))
            .collect()
    }

    #[test]
    fn the_final_take_of_an_import_that_goes_straight_to_finished_is_said_once_before_the_summary()
    {
        let earlier = done_take("260302_0089.wav", StoredAs::Flac, 1, 1);
        let last = done_take("260302_0090.wav", StoredAs::Flac, 1_300_000_000, 331);
        let mut finished = summary();
        finished.takes_done = 3;
        finished.last_done = Some(last);
        let (how, outputs, _, _) = followed(
            vec![
                running_with(2, Some(earlier.clone())),
                running_with(2, Some(earlier)),
                ImportStatus::Finished(finished),
            ],
            100,
        );
        assert_eq!(how, Followed::Finished);
        assert_eq!(
            stored_lines(&outputs),
            ["stored 260302_0090.wav  FLAC 1.3 GB  5m31s"]
        );
        let lines = said_lines(&outputs);
        let stored = lines.iter().position(|l| l.starts_with("stored ")).unwrap();
        assert!(lines[stored + 1].starts_with("Imported "), "{lines:?}");
    }

    #[test]
    fn a_finished_import_that_did_no_new_take_since_the_last_look_says_no_stored_line() {
        let last = done_take("260302_0090.wav", StoredAs::Flac, 1, 1);
        let mut finished = summary();
        finished.takes_done = 2;
        finished.last_done = Some(last.clone());
        let (_, outputs, _, _) = followed(
            vec![
                running_with(2, Some(last)),
                ImportStatus::Finished(finished),
            ],
            100,
        );
        assert_eq!(stored_lines(&outputs), Vec::<String>::new());
    }

    #[test]
    fn a_stop_and_a_failure_say_the_take_they_completed_last() {
        let last = done_take("260302_0090.wav", StoredAs::Wav, 52_000_000, 9);
        let mut stopped = progress(None);
        stopped.takes_done = 3;
        stopped.last_done = Some(last.clone());
        let (_, outputs, _, _) = followed(
            vec![
                running_with(2, None),
                ImportStatus::Stopped(stopped.clone()),
            ],
            100,
        );
        assert_eq!(
            stored_lines(&outputs),
            ["stored 260302_0090.wav  WAV 52 MB  9s"]
        );
        let (_, outputs, _, _) = followed(
            vec![
                running_with(2, None),
                ImportStatus::Failed {
                    error: ImportError::CardRemoved,
                    progress: Some(stopped),
                },
            ],
            100,
        );
        assert_eq!(stored_lines(&outputs).len(), 1);
    }

    #[test]
    fn when_several_takes_were_done_between_two_looks_the_latest_is_said_and_the_rest_counted() {
        let latest = done_take("260302_0094.wav", StoredAs::Flac, 1_300_000_000, 331);
        let (_, outputs, _, _) = followed(
            vec![
                running_with(2, None),
                running_with(5, Some(latest)),
                ImportStatus::Finished(summary()),
            ],
            100,
        );
        assert_eq!(
            stored_lines(&outputs),
            ["stored 260302_0094.wav  FLAC 1.3 GB  5m31s (and 2 more)"]
        );
    }

    #[test]
    fn the_user_letting_go_says_it_goes_on_and_asks_for_nothing_more() {
        let (how, outputs, slept, asked) = followed(
            vec![copying_status(1, 0, 0), copying_status(1, 20_000_000, 1)],
            2,
        );
        assert_eq!(how, Followed::Detached);
        assert_eq!(slept.len(), 2);
        assert_eq!(asked, 1);
        assert_eq!(outputs.last(), Some(&Output::Line(DETACHED.to_string())));
        assert_eq!(
            DETACHED,
            "Detached: the import continues on the node; mdma recordings import --status"
        );
    }

    #[test]
    fn a_failure_a_stop_and_an_import_that_is_gone_end_the_following() {
        let (how, outputs, _, _) = followed(
            vec![ImportStatus::Failed {
                error: ImportError::CardRemoved,
                progress: Some(progress(None)),
            }],
            100,
        );
        assert_eq!(how, Followed::Failed);
        assert_eq!(
            outputs[0],
            Output::Line("Import failed: the card was taken out".into())
        );
        let (how, outputs, _, _) = followed(vec![ImportStatus::Stopped(progress(None))], 100);
        assert_eq!(how, Followed::Stopped);
        assert_eq!(outputs.len(), 1);
        let (how, outputs, _, _) = followed(vec![ImportStatus::Idle], 100);
        assert_eq!(how, Followed::Failed);
        assert!(matches!(&outputs[0], Output::Line(l) if l.contains("no import running")));
    }

    #[test]
    fn a_status_the_node_cannot_give_is_the_failure() {
        let clock = FakeClock(Cell::new(0));
        let mut sleeper = FakeSleeper::new(&clock, 100);
        let mut ask = || Err(color_eyre::eyre::eyre!("the node went away"));
        let failed = follow(
            copying_status(1, 0, 0),
            &mut ask,
            &clock,
            &mut sleeper,
            &mut |_| {},
        );
        assert_eq!(failed.unwrap_err().to_string(), "the node went away");
    }
}
