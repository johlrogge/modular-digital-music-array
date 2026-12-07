//! `mdma usb import`: the music of a drive into the library (ADR-048).
//!
//! Always plan, then ask: the node mounts the drive read-only, reads it, hashes every audio file and
//! asks the library what it has; the plan says what an import would do. Without `--dry-run` the
//! person says yes (or `--yes` does), and the node copies what is new and has the library ingest
//! it. Both are jobs on the node: this command starts them and follows them, and Ctrl-C asks the
//! node to stop (nothing half-copied stays; running the command again continues, as a new plan).
//!
//! What is said of the plan is the upload's words (`mdma upload --dry-run`).

use crate::import_view::{LiveKey, Output, Sleeper};
use crate::upload_plan::summary_lines;
use color_eyre::eyre::eyre;
use hicli::Success;
use library_scan::Summary;
use mdma_client::{SourceClient, SourceName};
use recordings_view::duration::{duration_text, Precision};
use recordings_view::rate_text;
use source_protocol::{ImportRequest, ImportResponse, SourceRequest, SourceResponse};
use std::time::Duration;
use storage_primitives::ByteSize;
use usb_protocol::{DeviceRef, ImportPhase, ImportPlan, ImportSummary, Skipped, UsbImportStatus};

/// How often the node is asked how the job goes.
const POLL: Duration = Duration::from_secs(1);

/// The exit of a command that Ctrl-C ended: 128 and SIGINT.
fn detached() -> Success {
    Success::code(130)
}

/// How many files of each kind that are left out the plan names (the node says up to 200).
const NAMED: usize = 10;

/// The node, as an import needs it.
pub(crate) trait Node {
    fn ask(&self, request: ImportRequest) -> color_eyre::Result<ImportResponse>;
}

/// The source that has the `Import` capability.
pub(crate) struct SourceNode {
    pub(crate) client: SourceClient,
    pub(crate) name: SourceName,
}

impl Node for SourceNode {
    fn ask(&self, request: ImportRequest) -> color_eyre::Result<ImportResponse> {
        crate::source::source_call(
            &self.client,
            &self.name,
            &SourceRequest::Import(request),
            |response| match response {
                SourceResponse::Import(response) => Some(response),
                _ => None,
            },
        )
    }
}

/// The job as the node says it is; a refusal is the failure, in the node's words.
fn status_of(node: &dyn Node, request: ImportRequest) -> color_eyre::Result<UsbImportStatus> {
    match node.ask(request)? {
        ImportResponse::Status {
            status: Some(status),
        } => Ok(status),
        ImportResponse::Status { status: None } => Err(eyre!(
            "the node has no import to report (was its USB service restarted?)"
        )),
        ImportResponse::Refused { error } => Err(eyre!("{error}")),
    }
}

// ---------------------------------------------------------------------------------------------
// Words

fn files_text(count: usize) -> String {
    format!("{count} file{}", if count == 1 { "" } else { "s" })
}

/// `1.2 GB / 45.6 GB  85 MB/s  ~7m12s left`: how far the bytes are, and how fast.
fn bytes_text(done: u64, total: u64, per_second: u64) -> String {
    let mut text = format!("{} / {}", ByteSize::new(done), ByteSize::new(total));
    if per_second > 0 {
        text.push_str(&format!("  {}", rate_text(per_second as f64)));
        let left = total.saturating_sub(done);
        if left > 0 {
            let seconds = (left as f64 / per_second as f64).ceil() as u64;
            text.push_str(&format!(
                "  ~{} left",
                duration_text(seconds, Precision::Minutes)
            ));
        }
    }
    text
}

/// The line that says how the job goes now.
pub(crate) fn progress_line(status: &UsbImportStatus) -> String {
    let p = &status.progress;
    match status.phase {
        ImportPhase::Mounting => format!("mounting {}...", status.device),
        ImportPhase::Scanning => format!("looking for music on {}...", status.device),
        ImportPhase::Hashing => {
            let mut text = format!(
                "hashing {}/{} files  {}",
                p.files_done,
                p.files_total,
                bytes_text(p.bytes_done, p.bytes_total, p.bytes_per_sec)
            );
            if p.cache_hits > 0 {
                text.push_str(&format!("  ({} from the cache)", p.cache_hits));
            }
            text
        }
        ImportPhase::Copying => {
            let mut text = format!(
                "copying {}/{} files  {}",
                p.files_done,
                p.files_total,
                bytes_text(p.bytes_done, p.bytes_total, p.bytes_per_sec)
            );
            if let Some(current) = &p.current {
                text.push_str(&format!("  {current}"));
            }
            if p.converting > 0 {
                text.push_str(&format!("  ({} converting to FLAC)", p.converting));
            }
            text
        }
        phase => phase.to_string(),
    }
}

/// The wire summary as the upload's: so that its words say it.
fn upload_summary(summary: &ImportSummary) -> Summary {
    let tally = |t: usb_protocol::Tally| library_scan::Tally {
        files: t.files,
        bytes: t.bytes,
    };
    // No `..`: a field added on either side does not compile until both are taught it.
    let ImportSummary {
        total,
        new,
        by_content,
        converted,
        retagged,
        deleted,
        twins,
        unreadable,
        unsupported,
        cancelled,
    } = *summary;
    Summary {
        total: tally(total),
        new: tally(new),
        by_content,
        converted,
        retagged,
        deleted,
        twins,
        unreadable,
        unsupported,
        cancelled,
    }
}

fn skipped_lines(skipped: &[Skipped], count: usize) -> Vec<String> {
    let mut lines: Vec<String> = skipped
        .iter()
        .take(NAMED)
        .map(|s| format!("skipped   {}  ({})", s.name, s.reason))
        .collect();
    if count > lines.len() {
        lines.push(format!(
            "          ... and {} more not named",
            count - lines.len()
        ));
    }
    lines
}

/// What to do about files the node could not read, in the words of someone at a Mac.
fn unreadable_hints(unreadable: &[Skipped]) -> Vec<String> {
    let mut hints = Vec::new();
    if unreadable
        .iter()
        .any(|s| s.reason.to_lowercase().contains("permission denied"))
    {
        hints.push(
            "Some files are closed to the node (permission denied). A drive from a Mac: in Finder \
             select the drive, Get Info, Sharing & Permissions, set everyone to Read only, then \
             apply that to the enclosed items, and import again."
                .to_string(),
        );
    }
    if unreadable.iter().any(|s| s.reason.contains("compressed")) {
        hints.push(
            "A file of no bytes on a Mac drive is a compressed macOS file; the node cannot read \
             it. Copy it again from the Mac (or over the network drive) as a plain file."
                .to_string(),
        );
    }
    hints
}

/// What the plan says: where the files come from, what is new, and what is left out and why.
pub(crate) fn plan_lines(status: &UsbImportStatus, plan: &ImportPlan) -> Vec<String> {
    let mut lines = Vec::new();
    if let Some(note) = &status.note {
        lines.push(note.clone());
    }
    lines.push(format!(
        "{} (usb/{} in the inbox): {} of audio",
        status.device,
        status.label,
        files_text(plan.summary.total.files)
    ));
    lines.extend(summary_lines(&upload_summary(&plan.summary)));
    lines.extend(skipped_lines(&plan.unsupported, plan.summary.unsupported));
    lines.extend(skipped_lines(&plan.unreadable, plan.summary.unreadable));
    lines.extend(unreadable_hints(&plan.unreadable));
    lines
}

/// How the import ended.
pub(crate) fn finished_lines(status: &UsbImportStatus) -> Vec<String> {
    let mut lines = Vec::new();
    match status.phase {
        ImportPhase::Done => {
            lines.push(format!(
                "Imported {} from {}. Done - you can unplug {}.",
                files_text(status.imported),
                status.device,
                status.label
            ));
            if status.progress.converting > 0 {
                lines.push(format!(
                    "{} being converted to FLAC by the library in the background.",
                    files_text(status.progress.converting)
                ));
            }
        }
        ImportPhase::Cancelled => lines.push(format!(
            "Stopped: {} imported before the stop; nothing half-copied is left. Run the command \
             again to import the rest.",
            files_text(status.imported)
        )),
        _ => {}
    }
    if status.failed > 0 {
        lines.push(format!("{} not imported:", files_text(status.failed)));
        for failure in status.failures.iter().take(NAMED) {
            lines.push(format!("  {}: {}", failure.name, failure.reason));
        }
        if status.failed > NAMED {
            lines.push(format!("  ... and {} more", status.failed - NAMED));
        }
        lines.push(
            "Run the command again to retry them; what is imported is not copied twice.".into(),
        );
    }
    lines
}

// ---------------------------------------------------------------------------------------------
// The command

/// How following a job ended.
enum Followed {
    /// The job is at a phase the caller was waiting for.
    Reached(Box<UsbImportStatus>),
    /// The user let go a second time: the node goes on cancelling without us.
    Detached,
}

/// Ask how the job goes until `reached` says its phase is the one waited for. The first Ctrl-C asks
/// the node to cancel (and keeps following until it has); a second lets go.
fn follow(
    node: &dyn Node,
    sleeper: &mut dyn Sleeper,
    out: &mut dyn FnMut(Output),
    mut status: UsbImportStatus,
    reached: fn(ImportPhase) -> bool,
) -> color_eyre::Result<Followed> {
    let key = LiveKey::new(0, "import");
    let mut cancelling = false;
    loop {
        if reached(status.phase) {
            return Ok(Followed::Reached(Box::new(status)));
        }
        out(Output::Live {
            key,
            text: progress_line(&status),
        });
        if !sleeper.sleep(POLL) {
            if cancelling {
                out(Output::Line(
                    "Detached: the node is stopping on its own".to_string(),
                ));
                return Ok(Followed::Detached);
            }
            cancelling = true;
            sleeper.acknowledge();
            out(Output::Line(
                "Cancelling (Ctrl-C again to stop following)...".to_string(),
            ));
            status = status_of(node, ImportRequest::Cancel)?;
            continue;
        }
        status = status_of(node, ImportRequest::Status)?;
    }
}

/// Plan the import of `device`, say the plan, and unless `dry_run` ask (`confirm`, unless `yes`) and
/// carry it out. What `Success` is: a clean exit unless a file was not imported.
#[allow(clippy::too_many_arguments)]
pub(crate) fn run_with(
    node: &dyn Node,
    sleeper: &mut dyn Sleeper,
    out: &mut dyn FnMut(Output),
    confirm: &mut dyn FnMut(&str) -> hicli::Outcome<bool>,
    device: &DeviceRef,
    dry_run: bool,
    yes: bool,
) -> hicli::Outcome<Success> {
    let first = status_of(
        node,
        ImportRequest::Plan {
            device: device.clone(),
        },
    )?;
    let planned = match follow(node, sleeper, out, first, |phase| {
        phase == ImportPhase::Planned || phase.is_over()
    })? {
        Followed::Reached(status) => *status,
        Followed::Detached => return Ok(detached()),
    };
    match planned.phase {
        ImportPhase::Failed => {
            return Err(eyre!("{}", planned.error.as_deref().unwrap_or("the plan failed")).into())
        }
        ImportPhase::Cancelled => {
            out(Output::Line("Cancelled; nothing was copied.".to_string()));
            return Ok(Success::OK);
        }
        _ => {}
    }
    let (Some(plan), Some(plan_id)) = (&planned.plan, planned.plan_id) else {
        return Err(eyre!("the node planned without saying what").into());
    };
    plan_lines(&planned, plan)
        .into_iter()
        .for_each(|line| out(Output::Line(line)));

    // Until it starts, a plan holds the drive: it is given back whatever else happens.
    let give_back = |out: &mut dyn FnMut(Output)| {
        if let Err(e) = node.ask(ImportRequest::Cancel) {
            out(Output::Line(format!("Could not release the drive: {e}")));
        }
    };
    let new = plan.summary.new;
    if dry_run {
        give_back(out);
        out(Output::Line(
            "Dry run: nothing was copied. Run without --dry-run to import.".to_string(),
        ));
        return Ok(Success::OK);
    }
    if new.files == 0 {
        give_back(out);
        out(Output::Line("Nothing new to import.".to_string()));
        return Ok(Success::OK);
    }
    out(Output::Line(
        "Tip: a drive without power of its own can brown the Pi out; use a powered drive or \
         a powered hub."
            .to_string(),
    ));
    if !yes {
        let prompt = format!(
            "Import {} ({}) from {}? [y/N] ",
            files_text(new.files),
            ByteSize::new(new.bytes),
            planned.device
        );
        match confirm(&prompt) {
            Ok(true) => {}
            Ok(false) => {
                give_back(out);
                out(Output::Line("Not imported.".to_string()));
                return Ok(Success::OK);
            }
            Err(e) => {
                give_back(out);
                return Err(e);
            }
        }
    }

    // The partition the node chose, which is what the plan is for (the person may have named the
    // drive).
    let started = match status_of(
        node,
        ImportRequest::Start {
            device: DeviceRef::Kernel(planned.device.clone()),
            plan_id,
        },
    ) {
        Ok(started) => started,
        Err(e) => {
            // A refused start leaves the plan holding the drive: give it back.
            give_back(out);
            return Err(e.into());
        }
    };
    let ended = match follow(node, sleeper, out, started, |phase| phase.is_over())? {
        Followed::Reached(status) => *status,
        Followed::Detached => return Ok(detached()),
    };
    finished_lines(&ended)
        .into_iter()
        .for_each(|line| out(Output::Line(line)));
    match ended.phase {
        ImportPhase::Failed => {
            Err(eyre!("{}", ended.error.as_deref().unwrap_or("the import failed")).into())
        }
        _ => Ok(crate::output::success_unless(ended.failed > 0)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{help, parses, usage_error};
    use pretty_assertions::assert_eq;
    use removable_media::KernelName;
    use std::cell::RefCell;
    use std::collections::VecDeque;
    use usb_protocol::{FileFailure, ImportProgress, ImportRefusal, PlanId, Tally};

    /// A node that answers what it was told to, in order, and notes what it was asked.
    struct Scripted {
        asked: RefCell<Vec<ImportRequest>>,
        replies: RefCell<VecDeque<ImportResponse>>,
    }

    impl Scripted {
        fn new(replies: Vec<ImportResponse>) -> Self {
            Self {
                asked: RefCell::default(),
                replies: RefCell::new(replies.into()),
            }
        }

        /// What was asked, as the word of each request.
        fn asked(&self) -> Vec<&'static str> {
            self.asked
                .borrow()
                .iter()
                .map(|r| match r {
                    ImportRequest::Plan { .. } => "plan",
                    ImportRequest::Start { .. } => "start",
                    ImportRequest::Cancel => "cancel",
                    ImportRequest::Status => "status",
                })
                .collect()
        }
    }

    impl Node for Scripted {
        fn ask(&self, request: ImportRequest) -> color_eyre::Result<ImportResponse> {
            self.asked.borrow_mut().push(request);
            Ok(self
                .replies
                .borrow_mut()
                .pop_front()
                .expect("the node was asked more than the test expected"))
        }
    }

    /// Waits for nothing; says it was interrupted at the call `interrupt_on`.
    #[derive(Default)]
    struct Nap {
        calls: usize,
        interrupt_on: Option<usize>,
        acknowledged: usize,
    }

    impl Sleeper for Nap {
        fn sleep(&mut self, _: Duration) -> bool {
            self.calls += 1;
            Some(self.calls) != self.interrupt_on
        }

        fn acknowledge(&mut self) {
            self.acknowledged += 1;
        }
    }

    fn status(phase: ImportPhase) -> UsbImportStatus {
        UsbImportStatus {
            phase,
            device: KernelName::new("sda2").unwrap(),
            label: "MUSIC".into(),
            note: None,
            plan_id: None,
            progress: ImportProgress::default(),
            plan: None,
            imported: 0,
            failed: 0,
            failures: vec![],
            error: None,
        }
    }

    fn plan_with(new_files: usize, new_bytes: u64) -> ImportPlan {
        ImportPlan {
            summary: ImportSummary {
                total: Tally {
                    files: new_files + 1,
                    bytes: new_bytes + 10,
                },
                new: Tally {
                    files: new_files,
                    bytes: new_bytes,
                },
                by_content: 1,
                ..ImportSummary::default()
            },
            unsupported: vec![],
            unreadable: vec![],
        }
    }

    fn planned(new_files: usize) -> ImportResponse {
        ImportResponse::Status {
            status: Some(UsbImportStatus {
                plan_id: Some(PlanId::new(3)),
                plan: Some(plan_with(new_files, 15)),
                ..status(ImportPhase::Planned)
            }),
        }
    }

    fn reply(status: UsbImportStatus) -> ImportResponse {
        ImportResponse::Status {
            status: Some(status),
        }
    }

    struct Ran {
        result: hicli::Outcome<Success>,
        said: Vec<String>,
        asked: Vec<&'static str>,
        nap: Nap,
    }

    fn run(
        replies: Vec<ImportResponse>,
        dry_run: bool,
        yes: bool,
        answer: Result<bool, &'static str>,
        interrupt_on: Option<usize>,
    ) -> Ran {
        let node = Scripted::new(replies);
        let mut nap = Nap {
            interrupt_on,
            ..Nap::default()
        };
        let mut said = Vec::new();
        let mut confirm = |_: &str| answer.map_err(hicli::Failure::usage);
        let result = run_with(
            &node,
            &mut nap,
            &mut |output| match output {
                Output::Line(text) => said.push(text),
                Output::Live { .. } => {}
            },
            &mut confirm,
            &"sda2".parse().unwrap(),
            dry_run,
            yes,
        );
        let asked = node.asked();
        Ran {
            result,
            said,
            asked,
            nap,
        }
    }

    fn said(ran: &Ran) -> String {
        ran.said.join("\n")
    }

    fn done(imported: usize) -> UsbImportStatus {
        UsbImportStatus {
            imported,
            ..status(ImportPhase::Done)
        }
    }

    #[test]
    fn a_dry_run_says_the_plan_gives_the_drive_back_and_never_starts() {
        let ran = run(
            vec![
                reply(status(ImportPhase::Mounting)),
                reply(status(ImportPhase::Hashing)),
                planned(2),
                reply(status(ImportPhase::Cancelled)),
            ],
            true,
            false,
            Ok(true),
            None,
        );
        assert!(ran.result.is_ok());
        assert_eq!(ran.asked, ["plan", "status", "status", "cancel"]);
        let text = said(&ran);
        assert!(text.contains("2 new"), "{text}");
        assert!(text.contains("already there"), "{text}");
        assert!(text.contains("usb/MUSIC"), "{text}");
        assert!(text.contains("Dry run: nothing was copied"), "{text}");
    }

    #[test]
    fn an_import_that_is_confirmed_starts_follows_and_says_the_drive_can_be_unplugged() {
        let ran = run(
            vec![
                planned(2),
                reply(UsbImportStatus {
                    phase: ImportPhase::Copying,
                    ..status(ImportPhase::Copying)
                }),
                reply(done(2)),
            ],
            false,
            false,
            Ok(true),
            None,
        );
        assert!(ran.result.is_ok());
        assert_eq!(ran.asked, ["plan", "start", "status"]);
        let text = said(&ran);
        assert!(text.contains("Imported 2 files from sda2"), "{text}");
        assert!(text.contains("you can unplug MUSIC"), "{text}");
        assert!(text.contains("powered"), "the power tip: {text}");
    }

    #[test]
    fn yes_does_not_ask_and_no_gives_the_drive_back() {
        let sure = run(
            vec![planned(1), reply(done(1))],
            false,
            true,
            Err("must not be asked"),
            None,
        );
        assert!(sure.result.is_ok());
        assert_eq!(sure.asked, ["plan", "start"]);

        let no = run(
            vec![planned(1), reply(status(ImportPhase::Cancelled))],
            false,
            false,
            Ok(false),
            None,
        );
        assert_eq!(no.asked, ["plan", "cancel"]);
        assert!(said(&no).contains("Not imported"));
    }

    #[test]
    fn a_start_the_node_refuses_gives_the_drive_back_and_says_why() {
        let ran = run(
            vec![
                planned(2),
                ImportResponse::Refused {
                    error: ImportRefusal::Busy {
                        running: "a render".into(),
                    },
                },
                reply(status(ImportPhase::Cancelled)),
            ],
            false,
            true,
            Ok(true),
            None,
        );
        assert_eq!(ran.asked, ["plan", "start", "cancel"]);
        assert_eq!(
            ran.result.unwrap_err().message(),
            "busy: a render is running; try again when it is done"
        );
    }

    #[test]
    fn the_start_names_the_partition_the_node_chose_and_a_detach_while_planning_exits_130() {
        // a plan for sda2, asked for as `sda`
        let node = Scripted::new(vec![
            planned(2),
            reply(status(ImportPhase::Copying)),
            reply(done(2)),
        ]);
        let mut nap = Nap::default();
        run_with(
            &node,
            &mut nap,
            &mut |_| {},
            &mut |_| Ok(true),
            &"sda".parse().unwrap(),
            false,
            true,
        )
        .unwrap();
        let asked = node.asked.borrow();
        assert!(
            matches!(&asked[1], ImportRequest::Start { device, .. } if device.as_str() == "sda2"),
            "{asked:?}"
        );
        drop(asked);

        // Ctrl-C twice while the plan is made lets go, as it does while copying
        struct Impatient;
        impl Sleeper for Impatient {
            fn sleep(&mut self, _: Duration) -> bool {
                false
            }
        }
        let node = Scripted::new(vec![
            reply(status(ImportPhase::Mounting)),
            reply(status(ImportPhase::Mounting)),
        ]);
        let result = run_with(
            &node,
            &mut Impatient,
            &mut |_| {},
            &mut |_| Ok(true),
            &"sda2".parse().unwrap(),
            false,
            true,
        );
        assert_eq!(node.asked(), ["plan", "cancel"]);
        assert_eq!(
            format!("{:?}", result.unwrap()),
            format!("{:?}", Success::code(130))
        );
    }

    #[test]
    fn a_question_that_cannot_be_asked_gives_the_drive_back_and_fails() {
        let ran = run(
            vec![planned(1), reply(status(ImportPhase::Cancelled))],
            false,
            false,
            Err("not a terminal: pass --yes to confirm"),
            None,
        );
        assert_eq!(ran.asked, ["plan", "cancel"]);
        assert!(ran.result.unwrap_err().message().contains("--yes"));
    }

    #[test]
    fn nothing_new_is_said_and_the_drive_given_back_without_asking() {
        let ran = run(
            vec![planned(0), reply(status(ImportPhase::Cancelled))],
            false,
            false,
            Err("must not be asked"),
            None,
        );
        assert_eq!(ran.asked, ["plan", "cancel"]);
        assert!(said(&ran).contains("Nothing new"));
    }

    #[test]
    fn ctrl_c_while_copying_asks_the_node_to_cancel_and_follows_it_to_the_stop() {
        let copying = || reply(status(ImportPhase::Copying));
        let ran = run(
            vec![
                planned(3),
                copying(),
                copying(),
                reply(UsbImportStatus {
                    imported: 1,
                    ..status(ImportPhase::Cancelled)
                }),
            ],
            false,
            true,
            Ok(true),
            Some(1),
        );
        assert_eq!(ran.asked, ["plan", "start", "cancel", "status"]);
        assert_eq!(ran.nap.acknowledged, 1);
        let text = said(&ran);
        assert!(text.contains("Cancelling"), "{text}");
        assert!(text.contains("Stopped: 1 file imported"), "{text}");
        assert!(ran.result.is_ok());
    }

    #[test]
    fn a_second_ctrl_c_lets_go_and_the_node_goes_on() {
        let copying = || reply(status(ImportPhase::Copying));
        let node = Scripted::new(vec![planned(3), copying(), copying()]);
        let mut nap = Nap::default();
        // interrupted at the first and again at the second wait
        struct Twice<'a>(&'a mut Nap);
        impl Sleeper for Twice<'_> {
            fn sleep(&mut self, _: Duration) -> bool {
                self.0.calls += 1;
                self.0.calls > 2
            }
            fn acknowledge(&mut self) {
                self.0.acknowledged += 1;
            }
        }
        let mut lines = Vec::new();
        let result = run_with(
            &node,
            &mut Twice(&mut nap),
            &mut |o| {
                if let Output::Line(t) = o {
                    lines.push(t)
                }
            },
            &mut |_| Ok(true),
            &"sda2".parse().unwrap(),
            false,
            true,
        );
        assert!(result.is_ok());
        assert_eq!(node.asked(), ["plan", "start", "cancel"]);
        assert!(lines.iter().any(|l| l.contains("Detached")), "{lines:?}");
    }

    #[test]
    fn a_plan_that_failed_is_the_nodes_words_and_a_refusal_too() {
        let failed = run(
            vec![reply(UsbImportStatus {
                error: Some("failed to mount sda2: no driver".into()),
                ..status(ImportPhase::Failed)
            })],
            false,
            true,
            Ok(true),
            None,
        );
        assert_eq!(
            failed.result.unwrap_err().message(),
            "failed to mount sda2: no driver"
        );
        assert_eq!(failed.asked, ["plan"]);

        let busy = run(
            vec![ImportResponse::Refused {
                error: ImportRefusal::Busy {
                    running: "a render".into(),
                },
            }],
            false,
            true,
            Ok(true),
            None,
        );
        assert_eq!(
            busy.result.unwrap_err().message(),
            "busy: a render is running; try again when it is done"
        );
    }

    #[test]
    fn files_that_were_not_imported_are_listed_and_the_exit_says_so() {
        let ended = UsbImportStatus {
            imported: 1,
            failed: 1,
            failures: vec![FileFailure {
                name: "MUSIC/b.flac".into(),
                reason: "disk full".into(),
            }],
            ..status(ImportPhase::Done)
        };
        let ran = run(vec![planned(2), reply(ended)], false, true, Ok(true), None);
        let text = said(&ran);
        assert!(text.contains("1 file not imported:"), "{text}");
        assert!(text.contains("MUSIC/b.flac: disk full"), "{text}");
        assert_eq!(
            format!("{:?}", ran.result.unwrap()),
            format!("{:?}", Success::code(1))
        );
    }

    #[test]
    fn what_the_plan_leaves_out_is_named_with_the_way_out_for_a_mac() {
        let mut plan = plan_with(1, 5);
        plan.summary.unreadable = 1;
        plan.unreadable = vec![Skipped {
            name: "MUSIC/a.flac".into(),
            reason: "Permission denied (os error 13)".into(),
        }];
        plan.summary.unsupported = 12;
        plan.unsupported = (0..12)
            .map(|n| Skipped {
                name: format!("MUSIC/l{n}.flac"),
                reason: "a link".into(),
            })
            .collect();
        let lines = plan_lines(&status(ImportPhase::Planned), &plan).join("\n");
        assert!(
            lines.contains("skipped   MUSIC/a.flac  (Permission denied"),
            "{lines}"
        );
        assert!(lines.contains("... and 2 more not named"), "{lines}");
        assert!(lines.contains("Sharing & Permissions"), "{lines}");
    }

    #[test]
    fn the_progress_line_says_how_far_and_how_fast() {
        let hashing = UsbImportStatus {
            progress: ImportProgress {
                files_done: 3,
                files_total: 9,
                bytes_done: 30_000_000,
                bytes_total: 90_000_000,
                bytes_per_sec: 10_000_000,
                cache_hits: 2,
                ..ImportProgress::default()
            },
            ..status(ImportPhase::Hashing)
        };
        let line = progress_line(&hashing);
        assert!(line.starts_with("hashing 3/9 files"), "{line}");
        assert!(line.contains("left"), "{line}");
        assert!(line.contains("(2 from the cache)"), "{line}");

        let copying = UsbImportStatus {
            progress: ImportProgress {
                current: Some("MUSIC/a.flac".into()),
                converting: 1,
                ..ImportProgress::default()
            },
            ..status(ImportPhase::Copying)
        };
        let line = progress_line(&copying);
        assert!(line.contains("MUSIC/a.flac"), "{line}");
        assert!(line.contains("1 converting to FLAC"), "{line}");
        assert_eq!(
            progress_line(&status(ImportPhase::Mounting)),
            "mounting sda2..."
        );
    }

    #[test]
    fn the_commands_parse_and_the_help_names_what_they_take() {
        assert_eq!(parses(&["usb", "import", "sda1"]), ["usb", "import"]);
        assert_eq!(
            parses(&["usb", "import", "--dry-run", "MUSIC"]),
            ["usb", "import"]
        );
        assert_eq!(parses(&["usb", "import", "-y", "sda2"]), ["usb", "import"]);
        assert_eq!(parses(&["usb", "eject", "MUSIC"]), ["usb", "eject"]);
        usage_error(&["usb", "import"]);
        usage_error(&["usb", "eject"]);
        let text = help(&["usb", "import", "--help"]);
        assert!(text.contains("--dry-run"), "{text}");
        assert!(text.contains("--yes"), "{text}");
        assert!(text.contains("DEVICE"), "{text}");
    }
}
