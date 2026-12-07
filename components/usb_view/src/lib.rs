//! What is said of the import of a drive (ADR-048, ADR-049 section 8): the plan, how the job goes
//! and how it ended, in words. The CLI prints them, and the USB service puts them in its import
//! status answer (`ImportResponse::Status::lines`) for the console and any other client, so there
//! is one wording, said for the reader's [`Audience`]: a terminal is told the commands to run, a
//! screen is told what to press.
//!
//! What is said of the plan is the upload's words (`mdma upload --dry-run`).

pub use library_scan::Audience;
use library_scan::{summary_lines, Summary};
use storage_primitives::bytes_progress_text;
use usb_protocol::{ImportPhase, ImportPlan, ImportSummary, Skipped, UsbImportStatus};

/// How many files of each kind that are left out the plan names (the node says up to 200).
const NAMED: usize = 10;

/// `3 files`, `1 file`.
pub fn files_text(count: usize) -> String {
    format!("{count} file{}", if count == 1 { "" } else { "s" })
}

/// The line that says how the job goes now.
pub fn progress_line(status: &UsbImportStatus) -> String {
    let p = &status.progress;
    let bytes = || bytes_progress_text(p.bytes_done, p.bytes_total, p.bytes_per_sec as f64);
    match status.phase {
        ImportPhase::Mounting => format!("mounting {}...", status.device),
        ImportPhase::Scanning => format!("looking for music on {}...", status.device),
        ImportPhase::Hashing => {
            let mut text = format!(
                "hashing {}/{} files  {}",
                p.files_done,
                p.files_total,
                bytes()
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
                bytes()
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
pub fn plan_lines(status: &UsbImportStatus, plan: &ImportPlan, audience: Audience) -> Vec<String> {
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
    lines.extend(summary_lines(&upload_summary(&plan.summary), audience));
    lines.extend(skipped_lines(&plan.unsupported, plan.summary.unsupported));
    lines.extend(skipped_lines(&plan.unreadable, plan.summary.unreadable));
    lines.extend(unreadable_hints(&plan.unreadable));
    lines
}

/// How the import ended.
pub fn finished_lines(status: &UsbImportStatus, audience: Audience) -> Vec<String> {
    // What to do to get the rest: a terminal runs the command again, a screen presses the button.
    let again = match audience {
        Audience::Terminal => "Run the command again",
        Audience::Screen => "Import again",
    };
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
            "Stopped: {} imported before the stop; nothing half-copied is left. {again} to \
             import the rest.",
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
        lines.push(format!(
            "{again} to retry them; what is imported is not copied twice."
        ));
    }
    lines
}

/// What to say of the job as it is now, to a screen (the status answer's `lines`): the plan while
/// it waits to be started, the progress while it runs, and how it ended after.
pub fn status_lines(status: &UsbImportStatus) -> Vec<String> {
    match (status.phase, &status.plan) {
        (ImportPhase::Planned, Some(plan)) => plan_lines(status, plan, Audience::Screen),
        (phase, _) if phase.is_over() => finished_lines(status, Audience::Screen),
        _ => vec![progress_line(status)],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;
    use removable_media::KernelName;
    use usb_protocol::{FileFailure, ImportProgress, PlanId, Tally};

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
            job: 1,
            acknowledged: false,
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

    /// A plan with something of everything the words say something about.
    fn busy_plan() -> ImportPlan {
        let mut plan = plan_with(1, 5);
        plan.summary.unreadable = 2;
        plan.unreadable = vec![
            Skipped {
                name: "MUSIC/a.flac".into(),
                reason: "Permission denied (os error 13)".into(),
            },
            Skipped {
                name: "MUSIC/b.flac".into(),
                reason: "a compressed file".into(),
            },
        ];
        plan.summary.unsupported = 12;
        plan.unsupported = (0..12)
            .map(|n| Skipped {
                name: format!("MUSIC/l{n}.flac"),
                reason: "a link".into(),
            })
            .collect();
        plan.summary.twins = 1;
        plan.summary.deleted = 1;
        plan
    }

    fn failed_done() -> UsbImportStatus {
        UsbImportStatus {
            imported: 1,
            failed: 12,
            failures: (0..12)
                .map(|n| FileFailure {
                    name: format!("MUSIC/f{n}.flac"),
                    reason: "disk full".into(),
                })
                .collect(),
            ..status(ImportPhase::Done)
        }
    }

    #[test]
    fn what_the_plan_leaves_out_is_named_with_the_way_out_for_a_mac() {
        let lines = plan_lines(
            &status(ImportPhase::Planned),
            &busy_plan(),
            Audience::Terminal,
        )
        .join("\n");
        assert!(
            lines.contains("skipped   MUSIC/a.flac  (Permission denied"),
            "{lines}"
        );
        assert!(lines.contains("... and 2 more not named"), "{lines}");
        assert!(lines.contains("Sharing & Permissions"), "{lines}");
    }

    #[test]
    fn the_plan_says_where_the_files_go_and_what_is_new() {
        let planned = UsbImportStatus {
            note: Some("chose sda2, the largest data partition".into()),
            ..status(ImportPhase::Planned)
        };
        let lines = plan_lines(&planned, &plan_with(2, 15), Audience::Terminal);
        assert_eq!(lines[0], "chose sda2, the largest data partition");
        assert_eq!(lines[1], "sda2 (usb/MUSIC in the inbox): 3 files of audio");
        assert_eq!(lines[2], "2 new (15 bytes)");
    }

    #[test]
    fn a_terminal_is_told_the_commands_and_flags() {
        let plan = plan_lines(
            &status(ImportPhase::Planned),
            &busy_plan(),
            Audience::Terminal,
        )
        .join("\n");
        assert!(plan.contains("`mdma library track restore`"), "{plan}");
        assert!(plan.contains("see --list"), "{plan}");
        let done = finished_lines(&failed_done(), Audience::Terminal).join("\n");
        assert!(
            done.contains(
                "Run the command again to retry them; what is imported is not copied twice."
            ),
            "{done}"
        );
        let stopped = UsbImportStatus {
            imported: 1,
            ..status(ImportPhase::Cancelled)
        };
        assert_eq!(
            finished_lines(&stopped, Audience::Terminal).join("\n"),
            "Stopped: 1 file imported before the stop; nothing half-copied is left. Run the \
             command again to import the rest."
        );
    }

    #[test]
    fn a_screen_is_told_no_command_flag_or_code_and_to_import_again() {
        let stopped = UsbImportStatus {
            imported: 1,
            ..status(ImportPhase::Cancelled)
        };
        let all: Vec<String> = [
            plan_lines(
                &status(ImportPhase::Planned),
                &busy_plan(),
                Audience::Screen,
            ),
            finished_lines(&failed_done(), Audience::Screen),
            finished_lines(&stopped, Audience::Screen),
            finished_lines(
                &UsbImportStatus {
                    progress: ImportProgress {
                        converting: 2,
                        ..ImportProgress::default()
                    },
                    ..status(ImportPhase::Done)
                },
                Audience::Screen,
            ),
        ]
        .concat();
        assert!(all.len() > 15, "{all:?}");
        for line in &all {
            for bad in ["command", "--", "`"] {
                assert!(!line.contains(bad), "{bad:?} in {line:?}");
            }
        }
        let joined = all.join("\n");
        assert!(joined.contains("Import again to retry them"), "{joined}");
        assert!(
            joined.contains("Import again to import the rest"),
            "{joined}"
        );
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
    fn an_import_that_is_done_says_the_drive_can_be_unplugged_and_lists_failures() {
        let done = UsbImportStatus {
            imported: 1,
            failed: 1,
            failures: vec![FileFailure {
                name: "MUSIC/b.flac".into(),
                reason: "disk full".into(),
            }],
            ..status(ImportPhase::Done)
        };
        let text = finished_lines(&done, Audience::Terminal).join("\n");
        assert!(
            text.contains("Imported 1 file from sda2. Done - you can unplug MUSIC."),
            "{text}"
        );
        assert!(text.contains("1 file not imported:"), "{text}");
        assert!(text.contains("MUSIC/b.flac: disk full"), "{text}");
        assert_eq!(
            finished_lines(&status(ImportPhase::Failed), Audience::Screen),
            Vec::<String>::new()
        );
    }

    #[test]
    fn the_status_lines_follow_the_phase_and_are_said_to_a_screen() {
        let planned = UsbImportStatus {
            plan_id: Some(PlanId::new(3)),
            plan: Some(plan_with(2, 15)),
            ..status(ImportPhase::Planned)
        };
        assert_eq!(
            status_lines(&planned),
            plan_lines(&planned, &plan_with(2, 15), Audience::Screen)
        );
        assert_eq!(
            status_lines(&status(ImportPhase::Copying)),
            [progress_line(&status(ImportPhase::Copying))]
        );
        assert_eq!(
            status_lines(&UsbImportStatus {
                imported: 2,
                ..status(ImportPhase::Done)
            })[0],
            "Imported 2 files from sda2. Done - you can unplug MUSIC."
        );
    }

    #[test]
    fn the_status_lines_of_a_job_that_failed_was_cancelled_or_planned_without_a_plan() {
        // a failed job says nothing of its own: the error is the status's
        assert_eq!(
            status_lines(&UsbImportStatus {
                error: Some("failed to mount sda2: no driver".into()),
                ..status(ImportPhase::Failed)
            }),
            Vec::<String>::new()
        );
        // a failed job that had copied some says what was not imported
        let partly = UsbImportStatus {
            imported: 1,
            failed: 1,
            failures: vec![FileFailure {
                name: "MUSIC/b.flac".into(),
                reason: "disk full".into(),
            }],
            error: Some("x".into()),
            ..status(ImportPhase::Failed)
        };
        assert_eq!(status_lines(&partly)[0], "1 file not imported:");
        assert_eq!(
            status_lines(&UsbImportStatus {
                imported: 1,
                ..status(ImportPhase::Cancelled)
            }),
            [
                "Stopped: 1 file imported before the stop; nothing half-copied is left. Import \
                 again to import the rest."
            ]
        );
        // a plan that waits but is not there (it cannot happen on the node) falls back to the
        // phase word instead of panicking
        assert_eq!(status_lines(&status(ImportPhase::Planned)), ["planned"]);
    }
}
