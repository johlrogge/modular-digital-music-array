//! What `mdma recordings import` says, and how it follows an import (ADR-039 §8, slice 3b.3c).
//!
//! The import runs on the node for hours. The CLI starts it, then asks every two seconds how it
//! goes and says so. What is said is the shared `recordings_view`'s (the console shows the same
//! words): pure functions of the node's status, and the speed and the time left, which are
//! arithmetic over what has been seen of the byte count, since the node reports bytes and not
//! rates. What is the CLI's own is the terminal those lines go to and the loop that polls, which
//! takes its clock and its sleeper from the caller: the tests move a number and never wait.

use crate::ctx::node_command;
use color_eyre::Result;
use node_discovery::NodeSpec;
use recordings_protocol::{DoneTake, ImportError, ImportProgress, ImportStatus, ImportSummary};
use recordings_view::{
    copying_take, has_plan, header_line, new_takes_line, take_line, Estimator, Rate,
};
use std::ops::ControlFlow;
use std::time::Duration;

pub(crate) use recordings_view::{ImportCommand, LiveKey};

// The CLI's lines always say the commands to run (the console's, which has no shell, does not).

/// How an import that ended well ended.
pub(crate) fn summary_lines(summary: &ImportSummary, hints: &ImportCommand) -> Vec<String> {
    recordings_view::summary_lines(summary, Some(hints))
}

/// How an import that was stopped ended.
pub(crate) fn stopped_lines(progress: &ImportProgress, hints: &ImportCommand) -> Vec<String> {
    recordings_view::stopped_lines(progress, Some(hints))
}

/// How an import that failed ended, and what is left to do.
pub(crate) fn failed_lines(
    error: &ImportError,
    progress: Option<&ImportProgress>,
    hints: &ImportCommand,
) -> Vec<String> {
    recordings_view::failed_lines(error, progress, Some(hints))
}

/// What `--status` prints: the node's answer once.
pub(crate) fn status_lines(status: &ImportStatus, hints: &ImportCommand) -> Vec<String> {
    recordings_view::status_lines(status, Some(hints))
}

/// How often the node is asked how the import goes.
pub(crate) const POLL_INTERVAL: Duration = Duration::from_secs(2);

/// A copy that is not on a terminal says how far it is at most this often.
const QUIET_REPEAT: Duration = Duration::from_secs(30);

/// The commands the hints tell the user to run. A hint that is run as printed must reach the node
/// the import is on, so it repeats the `--node` the user gave on the command line; a node that
/// came from `MDMA_NODE` or discovery is reached the same way by the short form.
///
/// `node` is the `--node` of the command line, if it had one.
pub(crate) fn import_command(node: Option<&NodeSpec>) -> ImportCommand {
    ImportCommand::new(
        node_command(node, "recordings import"),
        node_command(node, "recordings restore"),
    )
}

/// What is said when the user lets go of an import that goes on.
pub(crate) fn detached(hints: &ImportCommand) -> String {
    format!(
        "Detached: the import continues on the node; {} --status",
        hints.command()
    )
}

/// What `--stop` says: a copy is cut short between two buffers and its partial file is removed,
/// an encode is not interrupted.
pub(crate) fn stopping(hints: &ImportCommand) -> String {
    format!(
        "Stopping: a copy in progress is abandoned (the partial file is cleaned up), an encode in progress finishes; {} --status",
        hints.command()
    )
}

// ---------------------------------------------------------------------------------------------
// The clock

/// What time it is, as a count since something fixed. Only differences matter.
pub(crate) trait Clock {
    fn now(&self) -> Duration;
}

/// Waits between two looks at the node.
pub(crate) trait Sleeper {
    /// Wait for `interval`. False if the user let go of the import in the meantime.
    fn sleep(&mut self, interval: Duration) -> bool;

    /// The interrupt that made [`sleep`](Self::sleep) say false has been dealt with: the next
    /// sleep waits again, and a second interrupt is a new one.
    fn acknowledge(&mut self) {}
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

/// How often a live line is rewritten at the most.
pub(crate) const REDRAW: Duration = Duration::from_millis(200);

/// One live line of progress on a sink (stderr), the way every long step of the CLI says it:
/// rewritten at most every [`REDRAW`] on a terminal, and kept as lines among the others.
/// What is not a terminal gets the live line only if asked (a log of the hashing wants it, the
/// upload says a line a file).
pub(crate) struct LiveLine {
    sink: Box<dyn std::io::Write + Send>,
    tty: bool,
    log_without_tty: bool,
    terminal: Terminal,
    started: std::time::Instant,
    last_drawn: Option<Duration>,
    key: LiveKey,
}

impl LiveLine {
    pub(crate) fn new(
        sink: Box<dyn std::io::Write + Send>,
        tty: bool,
        log_without_tty: bool,
        key: LiveKey,
    ) -> Self {
        Self {
            sink,
            tty,
            log_without_tty,
            terminal: Terminal::new(tty),
            started: std::time::Instant::now(),
            last_drawn: None,
            key,
        }
    }

    /// The time since this line began.
    pub(crate) fn elapsed(&self) -> Duration {
        self.started.elapsed()
    }

    fn write(&mut self, output: &Output) {
        use std::io::Write;
        let text = self.terminal.render(output, self.started.elapsed());
        let _ = self
            .sink
            .write_all(text.as_bytes())
            .and_then(|()| self.sink.flush());
    }

    /// Say `text(elapsed)` as the live line, unless it was said less than [`REDRAW`] ago (or
    /// `force`).
    pub(crate) fn show(&mut self, force: bool, text: impl FnOnce(Duration) -> String) {
        if !self.tty && !self.log_without_tty {
            return;
        }
        let now = self.elapsed();
        if !force
            && self
                .last_drawn
                .is_some_and(|at| now.saturating_sub(at) < REDRAW)
        {
            return;
        }
        self.last_drawn = Some(now);
        let output = Output::Live {
            key: self.key,
            text: text(now),
        };
        self.write(&output);
    }

    /// A line that stays.
    pub(crate) fn line(&mut self, text: &str) {
        self.write(&Output::Line(text.to_owned()));
    }

    /// End the output: the newline a live line still lacks.
    pub(crate) fn finish(&mut self) {
        use std::io::Write;
        let end = self.terminal.finish();
        let _ = self
            .sink
            .write_all(end.as_bytes())
            .and_then(|()| self.sink.flush());
    }
}

/// Run `work` with an `out` that writes to stdout as a terminal or a pipe wants it (`clock` says
/// when), and end the output. A closed pipe ends the writing quietly, as everywhere else.
pub(crate) fn with_stdout<T>(
    clock: &dyn Clock,
    work: impl FnOnce(&mut dyn FnMut(Output)) -> T,
) -> T {
    use std::io::{IsTerminal, Write};

    let mut terminal = Terminal::new(std::io::stdout().is_terminal());
    let result = {
        let mut write = |output: Output| {
            let text = terminal.render(&output, clock.now());
            let mut stdout = std::io::stdout().lock();
            let _ = stdout
                .write_all(text.as_bytes())
                .and_then(|()| stdout.flush());
        };
        work(&mut write)
    };
    let tail = terminal.finish();
    if !tail.is_empty() {
        print!("{tail}");
    }
    result
}

// ---------------------------------------------------------------------------------------------
// Following

/// How a [`poll`] ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Polled<R> {
    /// The step said it was over, with this.
    Done(R),
    /// The user let go while the loop waited.
    Interrupted,
}

/// The one loop that follows a job on the node: `step` is told the status (`first`, the one the
/// start was answered with, and then each that `ask` fetches every [`POLL_INTERVAL`]) and says
/// whether it goes on. The loop ends when the step breaks, when `ask` fails, or when the sleeper
/// says the user let go.
pub(crate) fn poll<S, R>(
    first: S,
    ask: &mut dyn FnMut() -> Result<S>,
    sleeper: &mut dyn Sleeper,
    step: &mut dyn FnMut(&S) -> ControlFlow<R>,
) -> Result<Polled<R>> {
    let mut status = first;
    loop {
        if let ControlFlow::Break(done) = step(&status) {
            return Ok(Polled::Done(done));
        }
        if !sleeper.sleep(POLL_INTERVAL) {
            return Ok(Polled::Interrupted);
        }
        status = ask()?;
    }
}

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
    hints: &ImportCommand,
    out: &mut dyn FnMut(Output),
) -> Result<Followed> {
    let mut rate = Rate::default();
    let mut estimator = Estimator::default();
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
    let mut step = |status: &ImportStatus| -> ControlFlow<Followed> {
        match status {
            ImportStatus::Running(progress) => {
                if !header_said && has_plan(progress) {
                    header_said = true;
                    out(Output::Line(header_line(progress)));
                }
                say_new(progress.takes_done, progress.last_done.as_ref(), out);
                let copying = copying_take(progress).map(|c| c.number);
                let now = clock.now();
                let speeds = rate.observe(now, progress.bytes_done.bytes(), copying);
                estimator.observe(now, progress);
                let eta = estimator.eta(now, progress, speeds);
                if let Some((key, text)) = take_line(progress, &eta) {
                    out(Output::Live { key, text });
                }
                ControlFlow::Continue(())
            }
            ImportStatus::Finished(summary) => {
                say_new(summary.takes_done, summary.last_done.as_ref(), out);
                summary_lines(summary, hints)
                    .into_iter()
                    .for_each(|l| out(Output::Line(l)));
                ControlFlow::Break(Followed::Finished)
            }
            ImportStatus::Stopped(progress) => {
                say_new(progress.takes_done, progress.last_done.as_ref(), out);
                stopped_lines(progress, hints)
                    .into_iter()
                    .for_each(|l| out(Output::Line(l)));
                ControlFlow::Break(Followed::Stopped)
            }
            ImportStatus::Failed { error, progress } => {
                if let Some(progress) = progress {
                    say_new(progress.takes_done, progress.last_done.as_ref(), out);
                }
                failed_lines(error, progress.as_ref(), hints)
                    .into_iter()
                    .for_each(|l| out(Output::Line(l)));
                ControlFlow::Break(Followed::Failed)
            }
            ImportStatus::Idle => {
                out(Output::Line(format!(
                    "The node has no import running any more (was it restarted?); to resume, run {}",
                    hints.resume_command()
                )));
                ControlFlow::Break(Followed::Failed)
            }
        }
    };
    match poll(first, ask, sleeper, &mut step)? {
        Polled::Done(followed) => Ok(followed),
        Polled::Interrupted => {
            out(Output::Line(detached(hints)));
            Ok(Followed::Detached)
        }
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
    use recordings_protocol::{
        Budget, CurrentTake, DeviceId, ImportError, ImportProgress, ImportSummary, Phase, StoredAs,
        TakeFailure, TakeName,
    };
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
            selection: None,
            skipped: vec![],
            restoring: None,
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
            bytes: Some(ByteSize::new(total)),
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
            selection: None,
            skipped: vec![],
            restoring: None,
        }
    }

    /// A recording id that starts with `first` (eight hex digits).
    fn id(first: u32) -> music_primitives::RecordingId {
        music_primitives::RecordingId::new(uuid::Uuid::from_u128(u128::from(first) << 96))
    }

    // -----------------------------------------------------------------------------------------
    // The terminal

    fn key(number: usize) -> LiveKey {
        LiveKey::new(number, "copying")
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
        followed_hinted(statuses, patience, &import_command(None))
    }

    fn followed_hinted(
        statuses: Vec<ImportStatus>,
        patience: usize,
        hints: &ImportCommand,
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
        let how = follow(first, &mut ask, &clock, &mut sleeper, hints, &mut |o| {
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
                "[ 1/25] 260314_0099.wav  copying 20 MB / 2.0 GB  10 MB/s  all ~2h53m left",
                "[ 1/25] 260314_0099.wav  copying 40 MB / 2.0 GB  10 MB/s  all ~2h10m left",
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
        assert_eq!(
            outputs.last(),
            Some(&Output::Line(detached(&import_command(None))))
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
            &import_command(None),
            &mut |_| {},
        );
        assert_eq!(failed.unwrap_err().to_string(), "the node went away");
    }

    // -----------------------------------------------------------------------------------------
    // The two-part ETA (ADR-039, slice 3b.4e), as it is followed

    const GB: u64 = 1_000_000_000;
    const MB: u64 = 1_000_000;

    /// A take in `phase` whose card file is `bytes` long.
    fn sized(number: usize, phase: Phase, bytes: u64) -> CurrentTake {
        CurrentTake {
            bytes: Some(ByteSize::new(bytes)),
            ..self::phase(number, phase)
        }
    }

    fn done_as(
        name: &str,
        bytes: u64,
        finish_seconds: Option<u64>,
        budget: Option<Budget>,
    ) -> DoneTake {
        DoneTake {
            finish_seconds,
            budget,
            ..done_take(name, StoredAs::Flac, bytes, 999)
        }
    }

    /// A progress with `bytes_left` bytes still to copy (the card holds 12 GB).
    fn with_left(mut p: ImportProgress, bytes_left: u64) -> ImportProgress {
        p.bytes_total = ByteSize::new(12 * GB);
        p.bytes_done = ByteSize::new(12 * GB - bytes_left);
        p
    }

    #[test]
    fn following_says_the_estimate_as_the_node_goes() {
        let at = |bytes_done, take_done| {
            let mut p = with_left(progress(Some(copying(2, take_done, 2 * GB))), 10 * GB);
            p.bytes_done = ByteSize::new(2 * GB + bytes_done);
            p.finishing = Some(sized(1, Phase::Encoding, 2 * GB));
            p.last_done = Some(done_as("a.wav", 2 * GB, Some(70), Some(Budget::Full)));
            ImportStatus::Running(p)
        };
        let (_, outputs, _, _) = followed(
            vec![
                at(0, 0),
                at(40 * MB, 40 * MB),
                ImportStatus::Finished(summary()),
            ],
            100,
        );
        let lines = said_lines(&outputs);
        // At the second look: 40 MB of 2.0 GB in 2 s is 20 MB/s. The copy has 98 s to run, the
        // finishing take 68 (70 s of work, 2 s ago): 98 + 70. All: 9.96 GB at 20 MB/s.
        assert_eq!(
            lines[lines.len() - 3],
            "[ 2/25] 260314_0099.wav  copying 40 MB / 2.0 GB  20 MB/s  (1 encoding)  \
             take ~2m48s left · all ~8m18s left"
        );
    }

    // -----------------------------------------------------------------------------------------
    // The hints name the node the user named

    fn named() -> ImportCommand {
        import_command(Some(&"mdma-stage2.local".parse().unwrap()))
    }

    #[test]
    fn a_hint_repeats_the_node_given_on_the_command_line_and_is_short_otherwise() {
        assert_eq!(import_command(None).command(), "mdma recordings import");
        assert_eq!(
            named().command(),
            "mdma --node mdma-stage2.local recordings import"
        );
        let with_port = import_command(Some(&"h.local:5556".parse().unwrap()));
        assert_eq!(
            with_port.command(),
            "mdma --node h.local:5556 recordings import"
        );
        assert_eq!(
            named().restore_command(&id(1)),
            format!("mdma --node mdma-stage2.local recordings restore {}", id(1))
        );
    }

    #[test]
    fn the_detached_and_stopping_hints_name_the_node() {
        assert_eq!(
            detached(&import_command(None)),
            "Detached: the import continues on the node; mdma recordings import --status"
        );
        assert_eq!(
            detached(&named()),
            "Detached: the import continues on the node; \
             mdma --node mdma-stage2.local recordings import --status"
        );
        let short = stopping(&import_command(None));
        assert!(
            short.ends_with("; mdma recordings import --status"),
            "{short}"
        );
        let long = stopping(&named());
        let command = "mdma --node mdma-stage2.local recordings import";
        assert!(long.ends_with(&format!("; {command} --status")), "{long}");
    }

    #[test]
    fn the_hints_to_run_it_again_name_the_node() {
        let short = import_command(None);
        let long = named();
        for (hints, command) in [
            (&short, "mdma recordings import"),
            (&long, "mdma --node mdma-stage2.local recordings import"),
        ] {
            assert_eq!(
                stopped_lines(&progress(None), hints),
                [format!(
                    "Import stopped after 2 of 25 takes; to continue, run {command}"
                )]
            );
            assert_eq!(
                failed_lines(&ImportError::CardRemoved, Some(&progress(None)), hints)[1],
                format!("2 of 25 takes imported before it stopped; to continue, run {command}")
            );
            let mut s = summary();
            s.failed = vec![TakeFailure {
                name: "a.wav".into(),
                cause: "gone".into(),
            }];
            assert_eq!(
                summary_lines(&s, hints)[2],
                format!("1 take could not be imported (to retry, run {command}):")
            );
            let (_, outputs, _, _) = followed_hinted(vec![ImportStatus::Idle], 100, hints);
            assert_eq!(
                said_lines(&outputs),
                [format!(
                    "The node has no import running any more (was it restarted?); \
                     to resume, run {command}"
                )]
            );
            // A whole-card import resumes as itself.
            assert_eq!(hints.resume_command(), hints.command());
        }
    }

    // -----------------------------------------------------------------------------------------
    // The hints of an import of one recording keep what it is of

    fn take() -> TakeName {
        "260302_0090".parse().unwrap()
    }

    fn selective() -> ImportCommand {
        import_command(None).with_selection(None, &take())
    }

    #[test]
    fn the_command_to_resume_one_recording_names_its_take_and_the_card_if_one_was_named() {
        let hints = selective();
        assert_eq!(hints.command(), "mdma recordings import");
        assert_eq!(
            hints.resume_command(),
            "mdma recordings import --take 260302_0090.wav"
        );
        let on_card = import_command(Some(&"mdma-stage2.local".parse().unwrap()))
            .with_selection(Some(&"sda1".parse().unwrap()), &take());
        assert_eq!(
            on_card.resume_command(),
            "mdma --node mdma-stage2.local recordings import --device sda1 --take 260302_0090.wav"
        );
        // `--status` asks about the import that runs, whatever it is of.
        assert_eq!(
            detached(&on_card),
            "Detached: the import continues on the node; \
             mdma --node mdma-stage2.local recordings import --status"
        );
    }

    #[test]
    fn every_hint_to_run_it_again_keeps_the_selection() {
        let resume = "mdma recordings import --take 260302_0090.wav";
        let hints = selective();
        assert_eq!(
            stopped_lines(&progress(None), &hints),
            [format!(
                "Import stopped after 2 of 25 takes; to continue, run {resume}"
            )]
        );
        assert_eq!(
            failed_lines(&ImportError::CardRemoved, Some(&progress(None)), &hints)[1],
            format!("2 of 25 takes imported before it stopped; to continue, run {resume}")
        );
        let mut s = summary();
        s.failed = vec![TakeFailure {
            name: "a.wav".into(),
            cause: "gone".into(),
        }];
        assert_eq!(
            summary_lines(&s, &hints)[2],
            format!("1 take could not be imported (to retry, run {resume}):")
        );
        let (_, outputs, _, _) = followed_hinted(vec![ImportStatus::Idle], 100, &hints);
        assert_eq!(
            said_lines(&outputs),
            [format!(
                "The node has no import running any more (was it restarted?); \
                 to resume, run {resume}"
            )]
        );
        // Followed to a stop, as the command does it.
        let mut stopped = progress(None);
        stopped.selection = Some(take());
        let (_, outputs, _, _) = followed_hinted(vec![ImportStatus::Stopped(stopped)], 100, &hints);
        assert_eq!(
            said_lines(&outputs).last().unwrap(),
            &format!("Import stopped after 2 of 25 takes; to continue, run {resume}")
        );
    }
}
