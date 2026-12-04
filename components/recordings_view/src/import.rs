//! How an import of a recorder's card goes, in words: the status the node answers, as the CLI's
//! lines (`mdma recordings import`, ADR-039 §8) and the console's progress show it.
//!
//! Everything that decides what is said is a pure function of the node's status
//! (`ImportProgress`, `ImportSummary`, `ImportError`). The speed and the time left are arithmetic
//! over what a watcher has seen of the byte count ([`Rate`], [`Estimator`]), since the node reports
//! bytes and not rates; they take their time as a `Duration` from the caller, so the tests move a
//! number and never wait.

use crate::duration::{duration_text as format_duration, Precision};
use crate::row::short_id;
use crate::text::plural;
use music_primitives::RecordingId;
use recordings_protocol::{
    Budget, CurrentTake, DeviceRef, DoneTake, ImportError, ImportProgress, ImportStatus,
    ImportSummary, Phase, SkipReason, SkippedChain, StoredAs, TakeFailure, TakeName,
    ENCODER_CHANGED,
};
use serde::Serialize;
use std::time::Duration;
use storage_primitives::ByteSize;

/// The commands the hints tell the user to run. A hint that is run as printed must reach the node
/// the import is on, so the caller decides how a command names the node (the CLI repeats the
/// `--node` the user gave).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportCommand {
    command: String,
    /// What running it again must repeat to be the same import: the card and the take of an
    /// import of one recording, nothing for the whole card; for a restore, the restore.
    resume: String,
    /// `mdma [--node N] recordings restore`: the command that brings a recording out of the bin.
    restore: String,
    /// What the recording being restored is called, if this is a restore (see
    /// [`ImportCommand::with_restoring`]).
    restoring: Option<String>,
}

impl Default for ImportCommand {
    /// The commands as they are without a `--node`.
    fn default() -> Self {
        Self::new("mdma recordings import", "mdma recordings restore")
    }
}

impl ImportCommand {
    /// `command` is `mdma [--node N] recordings import`, `restore` is `mdma [--node N] recordings
    /// restore`.
    pub fn new(command: impl Into<String>, restore: impl Into<String>) -> Self {
        let command = command.into();
        Self {
            resume: command.clone(),
            command,
            restore: restore.into(),
            restoring: None,
        }
    }

    /// For the restore of the recording `id`, called `name`: running it again is running the
    /// restore again (which continues where this one stopped).
    pub fn with_restoring(mut self, id: RecordingId, name: &str) -> Self {
        self.resume = self.restore_command(&id);
        self.restoring = Some(name.to_string());
        self
    }

    /// `mdma [--node N] recordings restore ID`: the command that restores the recording.
    pub fn restore_command(&self, id: &RecordingId) -> String {
        format!("{} {id}", self.restore)
    }

    /// For an import of the one recording that has `take` among its parts (on `device`, if one
    /// was named): running it again must import that recording and not the whole card.
    pub fn with_selection(mut self, device: Option<&DeviceRef>, take: &TakeName) -> Self {
        self.resume = self.command.clone();
        if let Some(device) = device {
            self.resume.push_str(&format!(" --device {device}"));
        }
        self.resume.push_str(&format!(" --take {take}"));
        self
    }

    /// `mdma [--node N] recordings import`: the command to ask how it goes (`--status`).
    pub fn command(&self) -> &str {
        &self.command
    }

    /// The command that imports again what this one imported: [`ImportCommand::command`] for the
    /// whole card, with `--device` and `--take` for one recording.
    pub fn resume_command(&self) -> &str {
        &self.resume
    }
}

/// A speed, as a size a second: `9 MB/s`.
pub fn rate_text(bytes_per_second: f64) -> String {
    format!("{}/s", ByteSize::new(bytes_per_second as u64))
}

/// A time left or taken: `1h58m`, `12m05s`, `42s`.
fn duration_text(seconds: u64) -> String {
    format_duration(seconds, Precision::Minutes)
}

/// The plan, said once it is known.
pub fn header_line(progress: &ImportProgress) -> String {
    if progress.restoring.is_some() {
        return format!(
            "Restoring from {}: {} to copy back ({})",
            progress.device_name,
            plural(progress.takes_new, "take"),
            progress.bytes_total,
        );
    }
    format!(
        "Importing from {}: {} ({}), {} already imported",
        progress.device_name,
        plural(progress.takes_new, "new take"),
        progress.bytes_total,
        progress.takes_known,
    )
}

/// Whether the node has made its plan: a status before that has nothing to say of the takes.
pub fn has_plan(progress: &ImportProgress) -> bool {
    progress.takes_new + progress.takes_known > 0 || progress.bytes_total.bytes() > 0
}

/// What identifies the line a take's progress is on: the same line is rewritten on a terminal as
/// long as it is the same take in the same phase.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LiveKey {
    number: usize,
    phase: &'static str,
}

impl LiveKey {
    /// The live line of step `number` in `phase`: it is rewritten while both stay the same.
    pub fn new(number: usize, phase: &'static str) -> Self {
        Self { number, phase }
    }
}

/// The take being copied (or copied and waiting to be taken), if there is one.
pub fn copying_take(progress: &ImportProgress) -> Option<&CurrentTake> {
    progress
        .current
        .as_ref()
        .filter(|current| matches!(current.phase, Phase::Copying { .. }))
}

/// The word for what is being done to a take: its line's word, and what the live line is keyed on.
fn phase_word(phase: &Phase) -> &'static str {
    match phase {
        Phase::Copying { .. } => "copying",
        Phase::Encoding => "encoding",
        Phase::Verifying => "verifying",
        Phase::Storing => "storing",
    }
}

/// The line for the take being worked on: `[ 4/25] 260314_0100.wav  copying 812 MB / 2.1 GB
/// 20 MB/s  (3 encoding)  take ~2m30s left · all ~16m40s left`. The take being copied is the
/// one shown, with the take being finished in brackets; when nothing is being copied the take
/// being finished is. The speed is that of the copying (the card's speed), the times left are
/// `eta`'s: only what is known is said.
pub fn take_line(progress: &ImportProgress, eta: &Eta) -> Option<(LiveKey, String)> {
    let current = progress.current.as_ref().or(progress.finishing.as_ref())?;
    let width = progress.takes_new.to_string().len();
    let phase = phase_word(&current.phase);
    let mut text = match &current.phase {
        Phase::Copying { done, total } => format!("copying {done} / {total}"),
        _ => phase.to_string(),
    };
    let mut says = |part: String| {
        text.push_str("  ");
        text.push_str(&part);
    };
    if let Some(speed) = eta.copying.filter(|speed| *speed > 0.0) {
        says(rate_text(speed));
    }
    if let (Some(_), Some(finishing)) = (copying_take(progress), progress.finishing.as_ref()) {
        says(format!(
            "({} {})",
            finishing.number,
            phase_word(&finishing.phase)
        ));
    }
    let left = |what: &str, seconds: Option<u64>| {
        seconds.map(|seconds| format!("{what} ~{} left", duration_text(seconds)))
    };
    let times: Vec<String> = [left("take", eta.take), left("all", eta.all)]
        .into_iter()
        .flatten()
        .collect();
    if !times.is_empty() {
        says(times.join(" · "));
    }
    Some((
        LiveKey {
            number: current.number,
            phase,
        },
        format!(
            "[{:>width$}/{}] {}  {text}",
            current.number, progress.takes_new, current.name
        ),
    ))
}

/// The line for a take that was completed: `stored 260302_0090.wav  FLAC 1.3 GB  5m31s`.
pub fn stored_line(done: &DoneTake) -> String {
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
pub fn new_takes_line(latest: &DoneTake, new: usize) -> String {
    match new {
        0 | 1 => stored_line(latest),
        more => format!("{} (and {} more)", stored_line(latest), more - 1),
    }
}

/// `hints` are the commands the lines tell the user to run; without them (`None`, as for the
/// console, whose users have no shell) the lines say what happened and name no command.
fn failure_lines(failed: &[TakeFailure], hints: Option<&ImportCommand>) -> Vec<String> {
    let mut lines = Vec::new();
    if !failed.is_empty() {
        let retry = hints.map_or_else(String::new, |hints| {
            format!(" (to retry, run {})", hints.resume_command())
        });
        lines.push(format!(
            "{} could not be imported{retry}:",
            plural(failed.len(), "take"),
        ));
        lines.extend(
            failed
                .iter()
                .map(|failure| format!("  {}: {}", failure.name, failure.cause)),
        );
    }
    lines
}

/// The chains an import left alone, each with why and the command that brings it back: nothing of
/// them was copied or stated, and no part was added to the recording that holds them.
fn skipped_lines(skipped: &[SkippedChain], hints: Option<&ImportCommand>) -> Vec<String> {
    let mut lines = Vec::new();
    if !skipped.is_empty() {
        lines.push(format!(
            "{} left alone, their recordings are in the bin:",
            plural(skipped.len(), "chain")
        ));
        for skip in skipped {
            let restore = hints.map_or_else(String::new, |hints| {
                format!(
                    "; restore it with `{}`",
                    hints.restore_command(&skip.recording)
                )
            });
            let why = match skip.reason {
                SkipReason::Binned => format!("in the bin{restore}"),
                SkipReason::Purged => format!("purged{restore} (its card must be attached)"),
                SkipReason::Unknown => "in a state this mdma does not know; update it".to_string(),
            };
            lines.push(format!("  {}: {why}", skip.first_part));
        }
    }
    lines
}

/// How an import that ended well ended.
pub fn summary_lines(summary: &ImportSummary, hints: Option<&ImportCommand>) -> Vec<String> {
    let mut lines = Vec::new();
    if let Some(id) = &summary.restoring {
        let name = hints
            .and_then(|hints| hints.restoring.clone())
            .unwrap_or_else(|| {
                let id = id.to_string();
                short_id(&id).to_string()
            });
        lines.push(format!(
            "Restored {name} ({} copied)",
            plural(summary.takes_done, "take")
        ));
        lines.extend(skipped_lines(&summary.skipped, hints));
        return lines;
    }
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
    lines.extend(failure_lines(&summary.failed, hints));
    if !summary.conflicts.is_empty() {
        lines.push(format!(
            "{} left alone, its takes are in several recordings:",
            plural(summary.conflicts.len(), "recording")
        ));
        for conflict in &summary.conflicts {
            let ids: Vec<String> = conflict
                .recordings
                .iter()
                .map(|id| short_id(&id.to_string()).to_string())
                .collect();
            lines.push(format!(
                "  {} is in {} ({})",
                conflict.first_part,
                plural(conflict.recordings.len(), "recording"),
                ids.join(", ")
            ));
        }
    }
    lines.extend(skipped_lines(&summary.skipped, hints));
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
pub fn stopped_lines(progress: &ImportProgress, hints: Option<&ImportCommand>) -> Vec<String> {
    let resume = hints.map_or_else(String::new, |hints| {
        format!("; to continue, run {}", hints.resume_command())
    });
    let mut lines = vec![format!(
        "Import stopped after {}{resume}",
        done_of(progress)
    )];
    lines.extend(failure_lines(&progress.failed, hints));
    lines
}

/// How an import that failed ended, and what is left to do.
pub fn failed_lines(
    error: &ImportError,
    progress: Option<&ImportProgress>,
    hints: Option<&ImportCommand>,
) -> Vec<String> {
    // Nothing to restore: no card is to be attached for that.
    if matches!(error, ImportError::NotPurged { .. }) {
        return vec![format!("Restore failed: {error}")];
    }
    let restoring = match error {
        ImportError::RestorePartsMissing { recording, .. }
        | ImportError::NotRestored { recording, .. } => Some(*recording),
        _ => progress.and_then(|progress| progress.restoring),
    };
    if let Some(id) = restoring {
        let mut lines = vec![format!("Restore failed: {error}")];
        // Running again cannot help when the encoder is not the one that made the takes.
        let encoder_changed = matches!(
            error,
            ImportError::NotRestored { causes, .. }
                if causes.iter().any(|cause| cause.contains(ENCODER_CHANGED))
        );
        if !encoder_changed {
            let restore = hints.map_or_else(
                || "restore it".to_string(),
                |hints| format!("run {}", hints.restore_command(&id)),
            );
            lines.push(format!(
                "The recording is still purged; attach its card and {restore} again"
            ));
        }
        return lines;
    }
    let mut lines = vec![format!("Import failed: {error}")];
    if let Some(progress) = progress.filter(|progress| progress.takes_done > 0) {
        let resume = hints.map_or_else(String::new, |hints| {
            format!("; to continue, run {}", hints.resume_command())
        });
        lines.push(format!(
            "{} imported before it stopped{resume}",
            done_of(progress)
        ));
    }
    if let Some(progress) = progress {
        lines.extend(failure_lines(&progress.failed, hints));
    }
    lines
}

/// What `--status` prints: the node's answer once, with no rate (one look cannot tell a speed).
pub fn status_lines(status: &ImportStatus, hints: Option<&ImportCommand>) -> Vec<String> {
    match status {
        ImportStatus::Idle => vec!["No import has run on the node since it started".to_string()],
        ImportStatus::Running(progress) => {
            let what = if progress.restoring.is_some() {
                "A restore"
            } else {
                "An import"
            };
            let mut lines = vec![format!("{what} is running")];
            if has_plan(progress) {
                lines.push(header_line(progress));
                lines.push(format!("{} done", done_of(progress)));
            }
            lines.extend(take_line(progress, &Eta::default()).map(|(_, text)| text));
            lines.extend(skipped_lines(&progress.skipped, hints));
            lines
        }
        ImportStatus::Finished(summary) => summary_lines(summary, hints),
        ImportStatus::Stopped(progress) => stopped_lines(progress, hints),
        ImportStatus::Failed { error, progress } => failed_lines(error, progress.as_ref(), hints),
    }
}

// ---------------------------------------------------------------------------------------------
// The speed

/// Two speeds of an import, in bytes a second.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Speeds {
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

/// The speeds of an import, from what a watcher has seen of its byte count: averages, which are
/// steady enough to give a time left that does not jump.
///
/// The byte count only grows while a take is copied, and a take is encoded and stored for
/// longer than it takes to copy: bytes over the time since the first look is the speed of the
/// import as a whole (right for the time left), but no speed of the card. That is bytes over the
/// time between two looks that both found the node copying the same take, and only those (between
/// two takes the node encoded, and the first of the next is not known to have started with the
/// look).
#[derive(Default)]
pub struct Rate {
    first: Option<Look>,
    last: Option<Look>,
    copied: u64,
    copy_time: Duration,
}

impl Rate {
    /// Note that `bytes_done` bytes were copied at `now`, and that the node was copying take
    /// number `copying` (or no take), and say the speeds so far once there are two looks to tell
    /// them from. A count that went down is another import: the speeds start again.
    pub fn observe(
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
// The time left

/// What the line says besides how far: the speed of the copy and the times left, each only when
/// it is known. `Eta::default()` knows nothing (one look at the node).
#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct Eta {
    /// The speed of the card, in bytes a second, while a take is being copied.
    pub copying: Option<f64>,
    /// Seconds until the take being copied is stored (or the last take finishing).
    pub take: Option<u64>,
    /// Seconds until the whole import is done.
    pub all: Option<u64>,
}

/// Seconds spent finishing, over bytes finished.
#[derive(Debug, Default, Clone, Copy)]
struct FinishSum {
    seconds: f64,
    bytes: f64,
}

impl FinishSum {
    fn rate(self) -> Option<f64> {
        (self.bytes > 0.0).then(|| self.seconds / self.bytes)
    }
}

/// How long finishing a byte takes, per budget: Σ `finish_seconds` over Σ bytes of the done takes
/// seen in this run. The budget changes with what the node does beside the import (an encode
/// while music plays takes much longer), so the rate that counts is the one of the budget the
/// latest done take ran with.
#[derive(Debug, Default)]
struct FinishRates {
    full: FinishSum,
    quiet: FinishSum,
    /// The budget of the latest done take seen.
    latest_budget: Option<Budget>,
    /// The budget of the latest done take that was reported with a time.
    latest_timed_budget: Option<Budget>,
    /// The take noted last, so one seen at every look is counted once.
    counted: Option<String>,
}

impl FinishRates {
    fn sum(&self, budget: Budget) -> FinishSum {
        match budget {
            Budget::Full => self.full,
            Budget::Quiet => self.quiet,
        }
    }

    fn sum_mut(&mut self, budget: Budget) -> &mut FinishSum {
        match budget {
            Budget::Full => &mut self.full,
            Budget::Quiet => &mut self.quiet,
        }
    }

    fn note(&mut self, done: &DoneTake) {
        if self.counted.as_deref() == Some(done.name.as_str()) {
            return;
        }
        self.counted = Some(done.name.clone());
        let Some(budget) = done.budget else { return };
        self.latest_budget = Some(budget);
        let bytes = done.bytes.bytes();
        if let Some(seconds) = done.finish_seconds.filter(|_| bytes > 0) {
            let sum = self.sum_mut(budget);
            sum.seconds += seconds as f64;
            sum.bytes += bytes as f64;
            self.latest_timed_budget = Some(budget);
        }
    }

    /// Seconds a byte takes to finish: the latest budget's rate, else the most recent rate of
    /// any budget, else unknown.
    fn rate(&self) -> Option<f64> {
        [self.latest_budget, self.latest_timed_budget]
            .into_iter()
            .flatten()
            .find_map(|budget| self.sum(budget).rate())
    }
}

/// The times left of an import, from what a watcher has seen of it: how long the node takes
/// to finish a take, and since when the take it is finishing was seen being finished (on the
/// clock the caller injects).
#[derive(Debug, Default)]
pub struct Estimator {
    rates: FinishRates,
    /// The number of the take being finished, and when it was first seen so.
    finishing_since: Option<(usize, Duration)>,
}

impl Estimator {
    /// Note what the node said at `now`.
    pub fn observe(&mut self, now: Duration, progress: &ImportProgress) {
        if let Some(done) = progress.last_done.as_ref() {
            self.rates.note(done);
        }
        let number = progress
            .finishing
            .as_ref()
            .map(|finishing| finishing.number);
        match (number, self.finishing_since) {
            (Some(number), Some((seen, _))) if number == seen => {}
            (Some(number), _) => self.finishing_since = Some((number, now)),
            (None, _) => self.finishing_since = None,
        }
    }

    /// Seconds to finish `take`, if its length and a rate are known.
    fn finish_time(&self, take: &CurrentTake) -> Option<f64> {
        let bytes = take
            .bytes
            .map(|bytes| bytes.bytes())
            .or(match &take.phase {
                Phase::Copying { total, .. } => Some(total.bytes()),
                _ => None,
            })?;
        Some(bytes as f64 * self.rates.rate()?)
    }

    /// Seconds until the take being finished is done: what is left of its estimate.
    fn finishing_left(&self, now: Duration, finishing: &CurrentTake) -> Option<f64> {
        let elapsed = self
            .finishing_since
            .filter(|(number, _)| *number == finishing.number)
            .map_or(0.0, |(_, since)| now.saturating_sub(since).as_secs_f64());
        Some((self.finish_time(finishing)? - elapsed).max(0.0))
    }

    /// The take being copied is stored when the copy is over and the finishing stage is free
    /// (the later of the two), and its own finishing is done.
    fn take_left_copying(
        &self,
        now: Duration,
        copying: &CurrentTake,
        finishing: Option<&CurrentTake>,
        copy_speed: Option<f64>,
    ) -> Option<f64> {
        let Phase::Copying { done, total } = &copying.phase else {
            return None;
        };
        let copy_left = total.bytes().saturating_sub(done.bytes()) as f64 / copy_speed?;
        let free_in = match finishing {
            Some(finishing) => self.finishing_left(now, finishing)?,
            None => 0.0,
        };
        Some(copy_left.max(free_in) + self.finish_time(copying)?)
    }

    /// The speed and the times left at `now`.
    pub fn eta(&self, now: Duration, progress: &ImportProgress, speeds: Option<Speeds>) -> Eta {
        let copying_now = copying_take(progress);
        let copy_speed = copying_now
            .and(speeds)
            .map(|speeds| speeds.copying)
            .filter(|speed| *speed > 0.0);
        let take = match (
            copying_now,
            progress.current.as_ref(),
            progress.finishing.as_ref(),
        ) {
            (Some(copying), _, finishing) => {
                self.take_left_copying(now, copying, finishing, copy_speed)
            }
            (None, None, Some(finishing)) => self.finishing_left(now, finishing),
            _ => None,
        };
        let bytes_left = progress
            .bytes_total
            .bytes()
            .saturating_sub(progress.bytes_done.bytes());
        let all = if bytes_left == 0 {
            take
        } else {
            speeds
                .filter(|speeds| speeds.overall > 0.0)
                .map(|speeds| (bytes_left as f64 / speeds.overall).max(take.unwrap_or(0.0)))
        };
        // An estimate that is used up (overdue) says nothing: it is left out, not said as 0 s.
        let left = |seconds: Option<f64>| {
            seconds
                .map(|seconds| seconds.round() as u64)
                .filter(|seconds| *seconds > 0)
        };
        Eta {
            copying: copy_speed,
            take: left(take),
            all: left(all),
        }
    }
}

// ---------------------------------------------------------------------------------------------
// The view

/// Where the import is, as a word.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ImportState {
    Idle,
    Running,
    Finished,
    Stopped,
    Failed,
}

/// The import as the console shows it. What does not apply to the state is `null`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ImportView {
    pub state: ImportState,
    /// A restore of a purged recording is the job, not an import of a card.
    pub restoring: bool,
    /// What the take being worked on is doing (`copying`, `encoding`, `verifying`, `storing`).
    pub phase: Option<&'static str>,
    /// How much of the bytes of the plan are copied, in whole percent.
    pub percent: Option<u8>,
    /// The takes done, and the new takes of the plan.
    pub takes_done: Option<usize>,
    pub takes_total: Option<usize>,
    /// The bytes copied, and the bytes of the plan.
    pub bytes_done: Option<u64>,
    pub bytes_total: Option<u64>,
    /// Seconds until the whole import is done, when the watcher has seen enough to tell.
    pub eta_seconds: Option<u64>,
    /// The line of the take being worked on while it runs: `[ 4/25] 260314_0100.wav  copying ...`.
    pub text: Option<String>,
    /// What an import that ended well did, as the CLI says it (lines joined by `\n`).
    pub finished: Option<String>,
    /// How an import that was stopped ended, as the CLI says it (lines joined by `\n`).
    pub stopped: Option<String>,
    /// Why an import that ended badly did.
    pub failed: Option<String>,
    /// The takes that could not be imported, each `name: cause`.
    pub failures: Vec<String>,
}

impl ImportView {
    /// The view of `status`; `eta` is what an [`Estimator`] made of the looks at a running import
    /// (`Eta::default()` knows nothing). The lines name no command to run: the console's users
    /// have no shell.
    pub fn new(status: &ImportStatus, eta: &Eta) -> Self {
        let blank = Self {
            state: ImportState::Idle,
            restoring: status.restoring().is_some(),
            phase: None,
            percent: None,
            takes_done: None,
            takes_total: None,
            bytes_done: None,
            bytes_total: None,
            eta_seconds: None,
            text: None,
            finished: None,
            stopped: None,
            failed: None,
            failures: Vec::new(),
        };
        let progressing = |state, progress: &ImportProgress| {
            let current = progress.current.as_ref().or(progress.finishing.as_ref());
            let total = progress.bytes_total.bytes();
            Self {
                state,
                phase: current.map(|take| phase_word(&take.phase)),
                percent: (total > 0).then(|| {
                    let done = u128::from(progress.bytes_done.bytes()) * 100 / u128::from(total);
                    // At most 100, by the `min`.
                    done.min(100) as u8
                }),
                takes_done: Some(progress.takes_done),
                takes_total: Some(progress.takes_new),
                bytes_done: Some(progress.bytes_done.bytes()),
                bytes_total: Some(total),
                failures: failures(&progress.failed),
                ..Self::clone(&blank)
            }
        };
        match status {
            ImportStatus::Idle => blank,
            ImportStatus::Running(progress) => Self {
                eta_seconds: eta.all,
                text: take_line(progress, eta).map(|(_, text)| text),
                ..progressing(ImportState::Running, progress)
            },
            ImportStatus::Stopped(progress) => Self {
                stopped: Some(stopped_lines(progress, None).join("\n")),
                ..progressing(ImportState::Stopped, progress)
            },
            ImportStatus::Failed { error, progress } => Self {
                failed: Some(error.to_string()),
                ..progress.as_ref().map_or_else(
                    || Self {
                        state: ImportState::Failed,
                        ..Self::clone(&blank)
                    },
                    |progress| progressing(ImportState::Failed, progress),
                )
            },
            ImportStatus::Finished(summary) => Self {
                state: ImportState::Finished,
                takes_done: Some(summary.takes_done),
                bytes_done: Some(summary.bytes_done.bytes()),
                finished: Some(summary_lines(summary, None).join("\n")),
                failures: failures(&summary.failed),
                ..blank
            },
        }
    }
}

fn failures(failed: &[TakeFailure]) -> Vec<String> {
    failed
        .iter()
        .map(|failure| format!("{}: {}", failure.name, failure.cause))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;
    use recordings_protocol::{ChainConflict, DeviceId};
    use serde_json::json;
    use storage_primitives::ByteSize;

    const GB: u64 = 1_000_000_000;
    const MB: u64 = 1_000_000;

    fn hints() -> ImportCommand {
        ImportCommand::default()
    }

    // The CLI's words name the commands to run; these say them with the hints given. The view's,
    // without any, are tested by their own.
    fn summary_lines(summary: &ImportSummary, hints: &ImportCommand) -> Vec<String> {
        super::summary_lines(summary, Some(hints))
    }

    fn stopped_lines(progress: &ImportProgress, hints: &ImportCommand) -> Vec<String> {
        super::stopped_lines(progress, Some(hints))
    }

    fn failed_lines(
        error: &ImportError,
        progress: Option<&ImportProgress>,
        hints: &ImportCommand,
    ) -> Vec<String> {
        super::failed_lines(error, progress, Some(hints))
    }

    fn status_lines(status: &ImportStatus, hints: &ImportCommand) -> Vec<String> {
        super::status_lines(status, Some(hints))
    }

    /// The commands of a user who named a node on the command line.
    fn named() -> ImportCommand {
        ImportCommand::new(
            "mdma --node mdma-stage2.local recordings import",
            "mdma --node mdma-stage2.local recordings restore",
        )
    }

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
    fn id(first: u32) -> RecordingId {
        format!("{first:08x}-0000-0000-0000-000000000000")
            .parse()
            .unwrap()
    }

    fn skip(first: &str, reason: SkipReason) -> SkippedChain {
        SkippedChain {
            first_part: first.into(),
            recording: id(0xaabbccdd),
            reason,
        }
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
    fn skipped_chains_are_listed_with_why_and_the_command_that_brings_them_back() {
        let mut done = summary();
        done.skipped = vec![
            skip("260314_0002.wav", SkipReason::Binned),
            skip("260314_0005.wav", SkipReason::Purged),
            skip("260314_0009.wav", SkipReason::Unknown),
        ];
        let restore = format!("mdma recordings restore {}", id(0xaabbccdd));
        assert_eq!(
            summary_lines(&done, &hints())[2..],
            [
                "3 chains left alone, their recordings are in the bin:".to_string(),
                format!("  260314_0002.wav: in the bin; restore it with `{restore}`"),
                format!(
                    "  260314_0005.wav: purged; restore it with `{restore}` (its card must be attached)"
                ),
                "  260314_0009.wav: in a state this mdma does not know; update it".to_string(),
            ]
        );
    }

    #[test]
    fn every_restore_hint_of_a_skipped_chain_keeps_the_node_the_user_named() {
        let hints = named();
        let mut done = summary();
        done.skipped = vec![
            skip("260314_0002.wav", SkipReason::Binned),
            skip("260314_0005.wav", SkipReason::Purged),
        ];
        let text = summary_lines(&done, &hints).join("\n");
        let restore = format!(
            "mdma --node mdma-stage2.local recordings restore {}",
            id(0xaabbccdd)
        );
        assert_eq!(text.matches(&restore).count(), 2, "{text}");
        assert!(!text.contains("`mdma recordings"), "{text}");
        // A status that is still running says them too.
        let mut busy = progress(None);
        busy.skipped = done.skipped.clone();
        let text = status_lines(&ImportStatus::Running(busy), &hints).join("\n");
        assert_eq!(text.matches(&restore).count(), 2, "{text}");
    }

    #[test]
    fn a_card_with_nothing_but_skipped_chains_still_says_nothing_new_and_what_was_left() {
        let mut done = summary();
        done.takes_done = 0;
        done.takes_known = 4;
        done.skipped = vec![skip("260314_0002.wav", SkipReason::Binned)];
        let lines = summary_lines(&done, &hints());
        assert_eq!(
            lines[0],
            "Nothing new to import from DR-40X (4 takes already imported)"
        );
        assert!(lines[1].starts_with("1 chain left alone"), "{lines:?}");
    }

    #[test]
    fn a_restore_is_followed_and_ends_with_the_title_and_the_takes_copied() {
        let hints = ImportCommand::default().with_restoring(id(1), "Friday night");
        let mut running = progress(None);
        running.restoring = Some(id(1));
        assert_eq!(
            header_line(&running),
            "Restoring from DR-40X: 25 takes to copy back (52.1 GB)"
        );
        assert_eq!(
            status_lines(&ImportStatus::Running(running), &hints)[0],
            "A restore is running"
        );
        let mut done = summary();
        done.restoring = Some(id(1));
        done.takes_done = 3;
        assert_eq!(
            summary_lines(&done, &hints),
            ["Restored Friday night (3 takes copied)"]
        );
        done.takes_done = 1;
        assert_eq!(
            summary_lines(&done, &hints),
            ["Restored Friday night (1 take copied)"]
        );
        // Asked for its status alone, the start of the id stands for the title.
        assert_eq!(
            summary_lines(&done, &self::hints())[0],
            "Restored 00000001 (1 take copied)"
        );
    }

    #[test]
    fn a_stopped_restore_resumes_by_restoring_again_with_the_node() {
        let hints = named().with_restoring(id(1), "Friday night");
        let mut stopped = progress(None);
        stopped.restoring = Some(id(1));
        let lines = stopped_lines(&stopped, &hints);
        assert!(
            lines[0].ends_with(&format!(
                "to continue, run mdma --node mdma-stage2.local recordings restore {}",
                id(1)
            )),
            "{lines:?}"
        );
    }

    #[test]
    fn a_failed_restore_says_it_is_still_purged_and_how_to_run_it_again() {
        let hints = hints();
        let error = ImportError::NotRestored {
            recording: id(1),
            causes: vec!["260314_0099.wav: the file changed on the card".into()],
        };
        assert_eq!(
            failed_lines(&error, None, &hints),
            [
                format!(
                    "Restore failed: the recording {} was not restored: 260314_0099.wav: the file changed on the card",
                    id(1)
                ),
                format!(
                    "The recording is still purged; attach its card and run mdma recordings restore {} again",
                    id(1)
                ),
            ]
        );
        // Any other error of a restore job is a failed restore too.
        let mut running = progress(None);
        running.restoring = Some(id(1));
        let lines = failed_lines(&ImportError::CardRemoved, Some(&running), &hints);
        assert_eq!(lines[0], "Restore failed: the card was taken out");
        // A restore that failed because the encoder changed cannot be helped by running it again.
        let drift = ImportError::NotRestored {
            recording: id(1),
            causes: vec![format!(
                "260314_0099.wav: cannot state the take: {ENCODER_CHANGED}"
            )],
        };
        let lines = failed_lines(&drift, None, &hints);
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert!(lines[0].starts_with("Restore failed: "), "{lines:?}");
        assert!(!lines[0].contains("attach its card"), "{lines:?}");
        // A recording that is not purged needs no card.
        let lines = failed_lines(&ImportError::NotPurged { recording: id(1) }, None, &hints);
        assert_eq!(
            lines,
            [format!(
                "Restore failed: the recording {} is not purged (any more); there is nothing to restore",
                id(1)
            )]
        );
        // An import's failure is as it was.
        let lines = failed_lines(&ImportError::CardRemoved, Some(&progress(None)), &hints);
        assert_eq!(lines[0], "Import failed: the card was taken out");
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
        let eta = Eta {
            copying: Some(9_800_000.0),
            take: None,
            all: Some(4_900),
        };
        let (_, line) = take_line(&p, &eta).unwrap();
        assert_eq!(
            line,
            "[ 3/25] 260314_0099.wav  copying 812 MB / 2.1 GB  9 MB/s  all ~1h21m left"
        );
        // Nothing known yet: only how far.
        let (_, line) = take_line(&p, &Eta::default()).unwrap();
        assert_eq!(line, "[ 3/25] 260314_0099.wav  copying 812 MB / 2.1 GB");
        // A speed of nothing is no speed.
        let nothing = Eta {
            copying: Some(0.0),
            ..Eta::default()
        };
        let (_, line) = take_line(&p, &nothing).unwrap();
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
        let eta = Estimator::default().eta(Duration::ZERO, &p, Some(speeds));
        let (_, line) = take_line(&p, &eta).unwrap();
        assert_eq!(
            line,
            "[ 3/25] 260314_0099.wav  copying 812 MB / 2.1 GB  20 MB/s  all ~1h54m left"
        );
    }

    #[test]
    fn the_other_phases_are_one_word_and_the_number_is_as_wide_as_the_count() {
        for (current, word) in [
            (phase(3, Phase::Encoding), "encoding"),
            (phase(3, Phase::Verifying), "verifying"),
            (phase(3, Phase::Storing), "storing"),
        ] {
            let (_, line) = take_line(&progress(Some(current)), &Eta::default()).unwrap();
            assert_eq!(line, format!("[ 3/25] 260314_0099.wav  {word}"));
        }
        let mut few = progress(Some(phase(7, Phase::Storing)));
        few.takes_new = 9;
        assert_eq!(
            take_line(&few, &Eta::default()).unwrap().1,
            "[7/9] 260314_0099.wav  storing"
        );
        assert_eq!(take_line(&progress(None), &Eta::default()), None);
    }

    #[test]
    fn a_summary_says_what_was_imported_and_how_long_it_took() {
        assert_eq!(
            summary_lines(&summary(), &hints()),
            [
                "Imported 25 takes (52.1 GB) from DR-40X in 1h58m",
                "116 already imported",
            ]
        );
        let mut none = summary();
        none.takes_done = 0;
        none.bytes_done = ByteSize::new(0);
        assert_eq!(
            summary_lines(&none, &hints()),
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
            summary_lines(&s, &hints()),
            [
                "Imported 23 takes (52.1 GB) from DR-40X in 1h58m",
                "116 already imported",
                "1 take could not be imported (to retry, run mdma recordings import):",
                "  260314_0100.wav: the file changed on the card after it was listed",
                "1 recording left alone, its takes are in several recordings:",
                "  260314_0098.wav is in 2 recordings (5ec0d1d0, 5ec0d1d1)",
            ]
        );
    }

    #[test]
    fn a_stop_and_a_failure_say_how_far_it_got_and_what_to_do() {
        let hints = hints();
        assert_eq!(
            stopped_lines(&progress(None), &hints),
            ["Import stopped after 2 of 25 takes; to continue, run mdma recordings import"]
        );
        assert_eq!(
            failed_lines(&ImportError::CardRemoved, Some(&progress(None)), &hints),
            [
                "Import failed: the card was taken out",
                "2 of 25 takes imported before it stopped; to continue, run mdma recordings import",
            ]
        );
        let mut none_done = progress(None);
        none_done.takes_done = 0;
        assert_eq!(
            failed_lines(&ImportError::NoRecorderAttached, Some(&none_done), &hints),
            ["Import failed: no recorder's card is attached"]
        );
        assert_eq!(
            failed_lines(&ImportError::AlreadyRunning, None, &hints),
            ["Import failed: an import is already running"]
        );
    }

    #[test]
    fn status_says_what_the_node_answered_once() {
        let hints = hints();
        assert_eq!(
            status_lines(&ImportStatus::Idle, &hints),
            ["No import has run on the node since it started"]
        );
        assert_eq!(
            status_lines(
                &ImportStatus::Running(progress(Some(copying(3, 812_000_000, 2_100_000_000)))),
                &hints,
            ),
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
            status_lines(&ImportStatus::Running(starting), &hints),
            ["An import is running"]
        );
        assert_eq!(
            status_lines(&ImportStatus::Finished(summary()), &hints).len(),
            2
        );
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

    #[test]
    fn several_takes_done_between_two_looks_are_one_line_and_a_count() {
        let latest = done_take("260302_0094.wav", StoredAs::Flac, 1_300_000_000, 331);
        assert_eq!(
            new_takes_line(&latest, 1),
            "stored 260302_0094.wav  FLAC 1.3 GB  5m31s"
        );
        assert_eq!(
            new_takes_line(&latest, 3),
            "stored 260302_0094.wav  FLAC 1.3 GB  5m31s (and 2 more)"
        );
    }

    // -----------------------------------------------------------------------------------------
    // The speed

    #[test]
    fn the_speeds_are_what_was_copied_between_the_looks() {
        let mut rate = Rate::default();
        let at = Duration::from_secs;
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
        let at = Duration::from_secs;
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
        let at = Duration::from_secs;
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
        let at = Duration::from_secs;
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
    // The two-part ETA (ADR-039, slice 3b.4e)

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

    fn speeds(copying: f64, overall: f64) -> Option<Speeds> {
        Some(Speeds { copying, overall })
    }

    /// What the take line says of `p` when it was seen at 0 s and is seen again `later` seconds
    /// on, with the speeds `speeds`.
    fn line_after(
        p: &ImportProgress,
        later: u64,
        speeds: Option<Speeds>,
    ) -> Option<(LiveKey, String)> {
        let mut estimator = Estimator::default();
        estimator.observe(Duration::ZERO, p);
        let now = Duration::from_secs(later);
        estimator.observe(now, p);
        take_line(p, &estimator.eta(now, p, speeds))
    }

    fn idle_example() -> ImportProgress {
        let mut p = with_left(progress(Some(copying(4, 400 * MB, 2 * GB))), 10 * GB);
        p.finishing = Some(sized(3, Phase::Encoding, 2 * GB));
        p.last_done = Some(done_as("a.wav", 2 * GB, Some(70), Some(Budget::Full)));
        p
    }

    #[test]
    fn idle_the_take_and_the_whole_import_each_say_what_is_left() {
        // Copy: 1.6 GB at 20 MB/s is 80 s. The finishing take, first seen 30 s ago, is 70 s of
        // work (35 s a GB): 40 s left. The later of the two, 80, plus the 70 of this take.
        // All: 10 GB at 10 MB/s.
        let p = idle_example();
        let (key, line) = line_after(&p, 30, speeds(20e6, 10e6)).unwrap();
        assert_eq!(
            line,
            "[ 4/25] 260314_0099.wav  copying 400 MB / 2.0 GB  20 MB/s  (3 encoding)  \
             take ~2m30s left · all ~16m40s left"
        );
        assert_eq!(key, LiveKey::new(4, "copying"));
    }

    #[test]
    fn while_playing_the_finishing_stage_is_what_the_take_waits_for() {
        // Quiet: 80 s a GB, so 160 s a take. The copy has 20 s left, the finishing take 100 s
        // (seen 60 s ago): 100 + 160. No overall speed, no `all`.
        let mut p = progress(Some(copying(4, 1_600 * MB, 2 * GB)));
        p.finishing = Some(sized(3, Phase::Encoding, 2 * GB));
        p.last_done = Some(done_as("a.wav", 2 * GB, Some(160), Some(Budget::Quiet)));
        let (_, line) = line_after(&p, 60, speeds(20e6, 0.0)).unwrap();
        assert_eq!(
            line,
            "[ 4/25] 260314_0099.wav  copying 1.6 GB / 2.0 GB  20 MB/s  (3 encoding)  \
             take ~4m20s left"
        );
    }

    #[test]
    fn a_finishing_stage_that_is_free_by_the_time_the_copy_ends_adds_nothing_to_the_wait() {
        // The finishing take is 70 s of work seen 100 s ago: free already. 80 s of copy + 70.
        let mut p = progress(Some(copying(4, 400 * MB, 2 * GB)));
        p.finishing = Some(sized(3, Phase::Storing, 2 * GB));
        p.last_done = Some(done_as("a.wav", 2 * GB, Some(70), Some(Budget::Full)));
        let (_, line) = line_after(&p, 100, speeds(20e6, 0.0)).unwrap();
        assert!(line.contains("(3 storing)"), "{line}");
        assert!(line.ends_with("take ~2m30s left"), "{line}");
    }

    #[test]
    fn with_nothing_finishing_the_copy_and_the_take_after_it_are_the_wait() {
        let mut p = progress(Some(copying(1, 400 * MB, 2 * GB)));
        p.last_done = Some(done_as("a.wav", 2 * GB, Some(70), Some(Budget::Full)));
        let (_, line) = line_after(&p, 0, speeds(20e6, 0.0)).unwrap();
        assert_eq!(
            line,
            "[ 1/25] 260314_0099.wav  copying 400 MB / 2.0 GB  20 MB/s  take ~2m30s left"
        );
    }

    #[test]
    fn the_rate_is_that_of_the_budget_the_latest_done_take_ran_with() {
        let mut p = progress(Some(copying(5, 0, 2 * GB)));
        p.finishing = None;
        p.last_done = Some(done_as("a.wav", GB, Some(35), Some(Budget::Full)));
        let now = Duration::ZERO;
        let mut estimator = Estimator::default();
        estimator.observe(now, &p);
        p.last_done = Some(done_as("b.wav", GB, Some(80), Some(Budget::Quiet)));
        estimator.observe(now, &p);
        // Quiet is 80 s a GB (the Full take is not averaged in): 2 GB is 160 s; the copy has
        // 100 s to run (2 GB at 20 MB/s).
        let eta = estimator.eta(now, &p, speeds(20e6, 0.0));
        assert_eq!(eta.take, Some(260));
        // Another Full take is done, so Full is the latest budget again.
        p.last_done = Some(done_as("c.wav", GB, Some(40), Some(Budget::Full)));
        estimator.observe(now, &p);
        // Full is (35 + 40) s over 2 GB: 37.5 s a GB, 75 s for the take.
        let eta = estimator.eta(now, &p, speeds(20e6, 0.0));
        assert_eq!(eta.take, Some(175));
    }

    #[test]
    fn a_budget_without_a_rate_yet_uses_the_most_recent_rate_of_the_other() {
        let mut p = progress(Some(copying(5, 0, 2 * GB)));
        p.last_done = Some(done_as("a.wav", GB, Some(35), Some(Budget::Full)));
        let now = Duration::ZERO;
        let mut estimator = Estimator::default();
        estimator.observe(now, &p);
        // The latest ran Quiet but was reported without a time: no Quiet rate yet.
        p.last_done = Some(done_as("b.wav", GB, None, Some(Budget::Quiet)));
        estimator.observe(now, &p);
        let eta = estimator.eta(now, &p, speeds(20e6, 0.0));
        assert_eq!(eta.take, Some(100 + 70));
    }

    #[test]
    fn the_last_take_has_only_the_finishing_stage_left() {
        let mut p = with_left(progress(None), 0);
        p.finishing = Some(sized(25, Phase::Encoding, 2 * GB));
        p.takes_done = 24;
        p.last_done = Some(done_as("a.wav", 2 * GB, Some(70), Some(Budget::Full)));
        // Seen 20 s ago, 70 s of work: 50 s. Nothing is left to copy, so all is the take.
        let (key, line) = line_after(&p, 20, speeds(20e6, 10e6)).unwrap();
        assert_eq!(
            line,
            "[25/25] 260314_0099.wav  encoding  take ~50s left · all ~50s left"
        );
        assert_eq!(key, LiveKey::new(25, "encoding"));
        // Overdue: the estimate is used up, so it is left out (not said as 0 s).
        let (_, line) = line_after(&p, 500, None).unwrap();
        assert_eq!(line, "[25/25] 260314_0099.wav  encoding");
    }

    #[test]
    fn the_whole_import_is_never_sooner_than_the_take() {
        let mut p = with_left(progress(Some(copying(4, 400 * MB, 2 * GB))), 1_600 * MB);
        p.last_done = Some(done_as("a.wav", 2 * GB, Some(70), Some(Budget::Full)));
        // The overall speed says 1.6 GB takes 16 s; the take alone is 80 + 70 s.
        let (_, line) = line_after(&p, 0, speeds(20e6, 100e6)).unwrap();
        assert!(
            line.ends_with("take ~2m30s left · all ~2m30s left"),
            "{line}"
        );
    }

    #[test]
    fn only_what_is_known_is_said() {
        // No take done yet: no rate, so only the whole import.
        let p = with_left(progress(Some(copying(1, 400 * MB, 2 * GB))), 10 * GB);
        let (_, line) = line_after(&p, 0, speeds(20e6, 10e6)).unwrap();
        assert_eq!(
            line,
            "[ 1/25] 260314_0099.wav  copying 400 MB / 2.0 GB  20 MB/s  all ~16m40s left"
        );
        // No speeds: neither, and no `ETA` word anywhere.
        let mut q = p.clone();
        q.last_done = Some(done_as("a.wav", 2 * GB, Some(70), Some(Budget::Full)));
        let (_, line) = line_after(&q, 0, None).unwrap();
        assert_eq!(line, "[ 1/25] 260314_0099.wav  copying 400 MB / 2.0 GB");
        // A finishing take whose length is not known cannot be estimated.
        let mut r = q.clone();
        r.finishing = Some(CurrentTake {
            bytes: None,
            ..sized(0, Phase::Encoding, 0)
        });
        let (_, line) = line_after(&r, 0, speeds(20e6, 0.0)).unwrap();
        assert!(!line.contains("take ~"), "{line}");
        assert!(!line.contains("ETA"), "{line}");
    }

    #[test]
    fn what_is_finishing_is_said_inside_the_copy_line_and_the_key_follows_the_copy() {
        let mut p = progress(Some(copying(4, 400 * MB, 2 * GB)));
        for (phase, word) in [
            (Phase::Encoding, "encoding"),
            (Phase::Verifying, "verifying"),
            (Phase::Storing, "storing"),
        ] {
            p.finishing = Some(sized(3, phase, 2 * GB));
            let (key, line) = take_line(&p, &Eta::default()).unwrap();
            assert_eq!(
                line,
                format!("[ 4/25] 260314_0099.wav  copying 400 MB / 2.0 GB  (3 {word})")
            );
            assert_eq!(key, LiveKey::new(4, "copying"));
        }
        // Nothing copying: the line is the finishing take's, and keyed on it.
        let mut last = progress(None);
        last.finishing = Some(sized(25, Phase::Storing, 2 * GB));
        let (key, line) = take_line(&last, &Eta::default()).unwrap();
        assert_eq!(line, "[25/25] 260314_0099.wav  storing");
        assert_eq!(key, LiveKey::new(25, "storing"));
    }

    #[test]
    fn a_done_take_is_counted_once_however_often_it_is_seen() {
        let mut p = progress(Some(copying(5, 0, 2 * GB)));
        p.last_done = Some(done_as("a.wav", GB, Some(35), Some(Budget::Full)));
        let now = Duration::ZERO;
        let mut estimator = Estimator::default();
        for _ in 0..3 {
            estimator.observe(now, &p);
        }
        // 35 s a GB however often it was seen; 2 GB is 70 s, the copy 100 s.
        let eta = estimator.eta(now, &p, speeds(20e6, 0.0));
        assert_eq!(eta.take, Some(170));
    }

    #[test]
    fn a_finishing_take_is_timed_from_when_it_was_first_seen_and_the_next_starts_again() {
        let at = Duration::from_secs;
        let mut p = progress(None);
        p.finishing = Some(sized(3, Phase::Encoding, 2 * GB));
        p.last_done = Some(done_as("a.wav", 2 * GB, Some(70), Some(Budget::Full)));
        let mut estimator = Estimator::default();
        estimator.observe(at(0), &p);
        estimator.observe(at(10), &p);
        assert_eq!(estimator.eta(at(20), &p, None).take, Some(50));
        // The next take: its clock starts when it is first seen.
        p.finishing = Some(sized(4, Phase::Encoding, 2 * GB));
        estimator.observe(at(20), &p);
        assert_eq!(estimator.eta(at(30), &p, None).take, Some(60));
    }

    #[test]
    fn one_look_says_both_slots_and_no_time_left() {
        let mut p = progress(Some(copying(4, 400 * MB, 2 * GB)));
        p.finishing = Some(sized(3, Phase::Encoding, 2 * GB));
        p.last_done = Some(done_as("a.wav", 2 * GB, Some(70), Some(Budget::Full)));
        let lines = status_lines(&ImportStatus::Running(p), &hints());
        assert_eq!(
            lines.last().unwrap(),
            "[ 4/25] 260314_0099.wav  copying 400 MB / 2.0 GB  (3 encoding)"
        );
        assert!(lines.iter().all(|l| !l.contains("left")), "{lines:?}");
    }

    #[test]
    fn a_copy_waiting_to_be_taken_is_a_copy_not_the_last_take() {
        // The copy is done (2.0 of 2.0 GB) and waits for the finishing stage, which has 20 s
        // left of its 70 (seen 50 s ago): the take is stored 20 + 70 s from now. Nothing is left
        // to copy, so all is the take, and the line stays the copy's.
        let mut p = with_left(progress(Some(copying(4, 2 * GB, 2 * GB))), 0);
        p.finishing = Some(sized(3, Phase::Encoding, 2 * GB));
        p.last_done = Some(done_as("a.wav", 2 * GB, Some(70), Some(Budget::Full)));
        let (key, line) = line_after(&p, 50, speeds(20e6, 10e6)).unwrap();
        assert_eq!(
            line,
            "[ 4/25] 260314_0099.wav  copying 2.0 GB / 2.0 GB  20 MB/s  (3 encoding)  \
             take ~1m30s left · all ~1m30s left"
        );
        assert_eq!(key, LiveKey::new(4, "copying"));
    }

    // -----------------------------------------------------------------------------------------
    // The view

    fn view(status: &ImportStatus) -> ImportView {
        ImportView::new(status, &Eta::default())
    }

    #[test]
    fn idle_says_nothing() {
        let view = view(&ImportStatus::Idle);
        assert_eq!(view.state, ImportState::Idle);
        assert!(!view.restoring);
        assert_eq!(view.text, None);
        assert_eq!(view.takes_done, None);
    }

    #[test]
    fn a_running_import_says_its_phase_counts_percent_and_line() {
        let mut p = progress(Some(copying(3, 812_000_000, 2_100_000_000)));
        p.bytes_done = ByteSize::new(13_025_000_000);
        let eta = Eta {
            copying: Some(9_800_000.0),
            take: None,
            all: Some(4_900),
        };
        let running = ImportView::new(&ImportStatus::Running(p), &eta);
        assert_eq!(running.state, ImportState::Running);
        assert_eq!(running.phase, Some("copying"));
        assert_eq!(running.percent, Some(25));
        assert_eq!(running.takes_done, Some(2));
        assert_eq!(running.takes_total, Some(25));
        assert_eq!(running.bytes_done, Some(13_025_000_000));
        assert_eq!(running.bytes_total, Some(52_100_000_000));
        assert_eq!(running.eta_seconds, Some(4_900));
        assert_eq!(
            running.text.as_deref(),
            Some("[ 3/25] 260314_0099.wav  copying 812 MB / 2.1 GB  9 MB/s  all ~1h21m left")
        );
        // Before the node has a plan there is no percent to be wrong about.
        let mut starting = progress(None);
        starting.bytes_total = ByteSize::new(0);
        let early = view(&ImportStatus::Running(starting));
        assert_eq!(early.percent, None);
        assert_eq!(early.phase, None);
        assert_eq!(early.text, None);
    }

    #[test]
    fn a_restore_is_marked_as_one() {
        let mut running = progress(None);
        running.restoring = Some(id(1));
        assert!(view(&ImportStatus::Running(running)).restoring);
    }

    #[test]
    fn a_finished_import_says_what_it_did_in_the_cli_words_without_its_commands() {
        let mut s = summary();
        s.failed = vec![TakeFailure {
            name: "a.wav".into(),
            cause: "gone".into(),
        }];
        let view = view(&ImportStatus::Finished(s.clone()));
        assert_eq!(view.state, ImportState::Finished);
        assert_eq!(
            view.finished.as_deref(),
            Some(
                [
                    "Imported 25 takes (52.1 GB) from DR-40X in 1h58m",
                    "116 already imported",
                    "1 take could not be imported:",
                    "  a.wav: gone",
                ]
                .join("\n")
                .as_str()
            )
        );
        assert_eq!(view.takes_done, Some(25));
        assert_eq!(view.failures, ["a.wav: gone"]);
        assert_eq!(view.failed, None);
    }

    #[test]
    fn a_stopped_import_says_how_far_it_got() {
        let view = view(&ImportStatus::Stopped(progress(None)));
        assert_eq!(view.state, ImportState::Stopped);
        assert_eq!(
            view.stopped.as_deref(),
            Some("Import stopped after 2 of 25 takes")
        );
        assert_eq!(view.takes_done, Some(2));
    }

    #[test]
    fn the_views_text_names_no_command_to_run() {
        // Stopped, with takes that failed.
        let mut stopped = progress(None);
        stopped.failed = vec![TakeFailure {
            name: "a.wav".into(),
            cause: "gone".into(),
        }];
        // Finished, with chains left alone and a failed take.
        let mut done = summary();
        done.failed = stopped.failed.clone();
        done.skipped = vec![
            skip("260314_0002.wav", SkipReason::Binned),
            skip("260314_0005.wav", SkipReason::Purged),
        ];
        // A restore that finished.
        let mut restored = summary();
        restored.restoring = Some(id(1));
        for (what, text) in [
            ("stopped", view(&ImportStatus::Stopped(stopped)).stopped),
            ("finished", view(&ImportStatus::Finished(done)).finished),
            ("restored", view(&ImportStatus::Finished(restored)).finished),
        ] {
            let text = text.unwrap();
            assert!(!text.contains("mdma "), "{what}: {text}");
            assert!(!text.contains("run "), "{what}: {text}");
        }
        let done = {
            let mut done = summary();
            done.skipped = vec![
                skip("260314_0002.wav", SkipReason::Binned),
                skip("260314_0005.wav", SkipReason::Purged),
            ];
            view(&ImportStatus::Finished(done)).finished.unwrap()
        };
        assert_eq!(
            done.lines().skip(2).collect::<Vec<_>>(),
            [
                "2 chains left alone, their recordings are in the bin:",
                "  260314_0002.wav: in the bin",
                "  260314_0005.wav: purged (its card must be attached)",
            ]
        );
    }

    #[test]
    fn without_commands_the_lines_still_say_what_to_do_in_words() {
        let stopped = super::stopped_lines(&progress(None), None);
        assert_eq!(stopped, ["Import stopped after 2 of 25 takes"]);
        assert_eq!(
            super::failed_lines(&ImportError::CardRemoved, Some(&progress(None)), None),
            [
                "Import failed: the card was taken out",
                "2 of 25 takes imported before it stopped",
            ]
        );
        let lines = super::failed_lines(
            &ImportError::NotRestored {
                recording: id(1),
                causes: vec!["a.wav: the file changed on the card".into()],
            },
            None,
            None,
        );
        assert_eq!(
            lines[1],
            "The recording is still purged; attach its card and restore it again"
        );
    }

    #[test]
    fn a_failed_import_says_why_and_keeps_how_far_it_came() {
        let view = view(&ImportStatus::Failed {
            error: ImportError::CardRemoved,
            progress: Some(progress(None)),
        });
        assert_eq!(view.state, ImportState::Failed);
        assert_eq!(view.failed.as_deref(), Some("the card was taken out"));
        assert_eq!(view.takes_done, Some(2));
        let early = self::view(&ImportStatus::Failed {
            error: ImportError::AlreadyRunning,
            progress: None,
        });
        assert_eq!(early.state, ImportState::Failed);
        assert_eq!(early.takes_done, None);
        assert_eq!(
            early.failed.as_deref(),
            Some("an import is already running")
        );
    }

    #[test]
    fn the_view_serializes_to_the_shape_the_console_reads() {
        assert_eq!(
            serde_json::to_value(view(&ImportStatus::Idle)).unwrap(),
            json!({
                "state": "idle",
                "restoring": false,
                "phase": null,
                "percent": null,
                "takes_done": null,
                "takes_total": null,
                "bytes_done": null,
                "bytes_total": null,
                "eta_seconds": null,
                "text": null,
                "finished": null,
                "stopped": null,
                "failed": null,
                "failures": [],
            })
        );
        let mut p = progress(Some(copying(3, 812_000_000, 2_100_000_000)));
        p.bytes_done = ByteSize::new(13_025_000_000);
        let eta = Eta {
            copying: None,
            take: None,
            all: Some(4_900),
        };
        assert_eq!(
            serde_json::to_value(ImportView::new(&ImportStatus::Running(p), &eta)).unwrap(),
            json!({
                "state": "running",
                "restoring": false,
                "phase": "copying",
                "percent": 25,
                "takes_done": 2,
                "takes_total": 25,
                "bytes_done": 13_025_000_000u64,
                "bytes_total": 52_100_000_000u64,
                "eta_seconds": 4_900,
                "text": "[ 3/25] 260314_0099.wav  copying 812 MB / 2.1 GB  all ~1h21m left",
                "finished": null,
                "stopped": null,
                "failed": null,
                "failures": [],
            })
        );
        assert_eq!(
            serde_json::to_value(view(&ImportStatus::Finished(summary()))).unwrap(),
            json!({
                "state": "finished",
                "restoring": false,
                "phase": null,
                "percent": null,
                "takes_done": 25,
                "takes_total": null,
                "bytes_done": 52_100_000_000u64,
                "bytes_total": null,
                "eta_seconds": null,
                "text": null,
                "finished": "Imported 25 takes (52.1 GB) from DR-40X in 1h58m\n116 already imported",
                "stopped": null,
                "failed": null,
                "failures": [],
            })
        );
        assert_eq!(
            serde_json::to_value(view(&ImportStatus::Failed {
                error: ImportError::CardRemoved,
                progress: None,
            }))
            .unwrap()["failed"],
            "the card was taken out"
        );
    }
}
