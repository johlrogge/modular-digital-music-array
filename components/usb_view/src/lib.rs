//! What is said of the import of a drive (ADR-048, ADR-049 section 8): the plan, how the job goes
//! and how it ended, in words. The CLI prints them, and the USB service puts them in its import
//! status answer (`ImportResponse::Status::lines`) for the console and any other client, so there
//! is one wording, said for the reader's [`Audience`]: a terminal is told the commands to run, a
//! screen is told what to press.
//!
//! What is said of the plan is the upload's words (`mdma upload --dry-run`).

pub use library_scan::Audience;
use library_scan::{screen_summary_lines, summary_lines, tracks_text, Summary};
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

/// How the job goes now, said to a screen: the headline, then what is being worked on. No device
/// name; the numbers are tracks.
pub fn screen_progress_lines(status: &UsbImportStatus) -> Vec<String> {
    let p = &status.progress;
    let bytes = || bytes_progress_text(p.bytes_done, p.bytes_total, p.bytes_per_sec as f64);
    match status.phase {
        ImportPhase::Mounting => vec!["Looking at the drive...".to_string()],
        ImportPhase::Scanning => vec!["Looking for music on the drive...".to_string()],
        ImportPhase::Hashing => vec![format!(
            "Checking {} of {}  {}",
            p.files_done,
            tracks_text(p.files_total),
            bytes()
        )],
        ImportPhase::Copying => {
            let mut lines = vec![format!(
                "Copying {} of {}  {}",
                p.files_done,
                tracks_text(p.files_total),
                bytes()
            )];
            if let Some(current) = &p.current {
                lines.push(current.clone());
            }
            if p.converting > 0 {
                lines.push(format!("{} converting to FLAC", tracks_text(p.converting)));
            }
            lines
        }
        phase => vec![phase.to_string()],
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
        purged,
        restored,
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
        purged,
        restored,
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
    match audience {
        Audience::Terminal => {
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
        }
        // A screen is told what will happen first, then only what there is something to say of;
        // the note (which names the partition) and the device are not for it.
        Audience::Screen => lines.extend(screen_summary_lines(
            &upload_summary(&plan.summary),
            &format!("usb/{} in the inbox", status.label),
        )),
    }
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
    // What the audio files are called: a terminal's `file`, a screen's friendlier `track`.
    let count = |n: usize| match audience {
        Audience::Terminal => files_text(n),
        Audience::Screen => tracks_text(n),
    };
    let mut lines = Vec::new();
    match (status.phase, audience) {
        (ImportPhase::Done, Audience::Terminal) => {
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
        (ImportPhase::Done, Audience::Screen) => {
            lines.push(format!(
                "Imported {}. Done - you can unplug {}.",
                count(status.imported),
                status.label
            ));
            if status.progress.converting > 0 {
                lines.push(format!(
                    "{} being converted to FLAC in the background.",
                    count(status.progress.converting)
                ));
            }
        }
        (ImportPhase::Cancelled, _) => lines.push(format!(
            "Stopped: {} imported before the stop; nothing half-copied is left. {again} to \
             import the rest.",
            count(status.imported)
        )),
        _ => {}
    }
    if status.failed > 0 {
        lines.push(format!("{} not imported:", count(status.failed)));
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
        _ => screen_progress_lines(status),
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
            rekordbox: None,
            kind: usb_protocol::PlanKind::Music,
            all_sent: false,
            failure: None,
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
            screen_progress_lines(&status(ImportPhase::Copying))
        );
        assert_eq!(
            status_lines(&UsbImportStatus {
                imported: 2,
                ..status(ImportPhase::Done)
            })[0],
            "Imported 2 tracks. Done - you can unplug MUSIC."
        );
    }

    /// The drive of the stage2 screenshot: 7 files, 6 new, one of them a twin of another.
    fn cdj_status() -> UsbImportStatus {
        UsbImportStatus {
            label: "CDJ_RB_HW1".into(),
            device: KernelName::new("sda").unwrap(),
            ..status(ImportPhase::Planned)
        }
    }

    #[test]
    fn a_screen_is_told_what_will_be_copied_and_only_the_details_that_are_not_zero() {
        let plan = ImportPlan {
            summary: ImportSummary {
                total: Tally {
                    files: 7,
                    bytes: 695_000_000,
                },
                new: Tally {
                    files: 6,
                    bytes: 590_000_000,
                },
                twins: 1,
                ..ImportSummary::default()
            },
            unsupported: vec![],
            unreadable: vec![],
        };
        assert_eq!(
            plan_lines(&cdj_status(), &plan, Audience::Screen),
            [
                "6 new tracks to copy (590 MB) into usb/CDJ_RB_HW1 in the inbox",
                "1 duplicate on the drive, copied once",
            ]
        );
    }

    #[test]
    fn a_screen_with_nothing_new_is_told_so() {
        let plan = ImportPlan {
            summary: ImportSummary {
                total: Tally {
                    files: 7,
                    bytes: 695_000_000,
                },
                by_content: 7,
                ..ImportSummary::default()
            },
            unsupported: vec![],
            unreadable: vec![],
        };
        assert_eq!(
            plan_lines(&cdj_status(), &plan, Audience::Screen),
            ["Nothing new to copy: all 7 are already there"]
        );
    }

    #[test]
    fn a_screen_is_told_each_detail_that_is_not_zero_and_one_new_track_in_the_singular() {
        let plan = ImportPlan {
            summary: ImportSummary {
                total: Tally {
                    files: 12,
                    bytes: 1_000_000,
                },
                new: Tally {
                    files: 1,
                    bytes: 500_000,
                },
                by_content: 2,
                converted: 1,
                retagged: 2,
                deleted: 1,
                purged: 0,
                restored: 0,
                twins: 2,
                unreadable: 1,
                unsupported: 1,
                cancelled: 0,
            },
            unsupported: vec![],
            unreadable: vec![],
        };
        // (the names of what is left out follow the counts; here the node named none)
        assert_eq!(
            plan_lines(&cdj_status(), &plan, Audience::Screen)[..6],
            [
                "1 new track to copy (500 KB) into usb/CDJ_RB_HW1 in the inbox",
                "2 duplicates on the drive, copied once",
                "3 already in the library",
                "2 retagged (tags compared later)",
                "1 deleted on the node, skipped",
                "2 unreadable or unsupported, skipped",
            ]
        );
    }

    #[test]
    fn a_screen_never_hears_the_device_and_the_terminal_still_does() {
        let planned = UsbImportStatus {
            note: Some("chose sda, the largest data partition".into()),
            ..cdj_status()
        };
        let screen = plan_lines(&planned, &plan_with(2, 15), Audience::Screen).join("\n");
        assert!(!screen.contains("sda"), "{screen}");
        let progress = [
            ImportPhase::Mounting,
            ImportPhase::Scanning,
            ImportPhase::Hashing,
            ImportPhase::Copying,
        ]
        .map(|phase| {
            screen_progress_lines(&UsbImportStatus {
                device: KernelName::new("sda").unwrap(),
                ..status(phase)
            })
            .join("\n")
        })
        .join("\n");
        assert!(!progress.contains("sda"), "{progress}");
        let done = finished_lines(
            &UsbImportStatus {
                device: KernelName::new("sda").unwrap(),
                imported: 1,
                ..status(ImportPhase::Done)
            },
            Audience::Screen,
        );
        assert_eq!(done, ["Imported 1 track. Done - you can unplug MUSIC."]);
        let terminal = plan_lines(&planned, &plan_with(2, 15), Audience::Terminal).join("\n");
        assert!(terminal.contains("sda (usb/CDJ_RB_HW1"), "{terminal}");
    }

    #[test]
    fn a_screen_is_told_how_the_copy_goes_in_short_lines() {
        let copying = UsbImportStatus {
            progress: ImportProgress {
                files_done: 3,
                files_total: 9,
                current: Some("MUSIC/a.flac".into()),
                converting: 1,
                ..ImportProgress::default()
            },
            ..status(ImportPhase::Copying)
        };
        let lines = screen_progress_lines(&copying);
        assert!(lines[0].starts_with("Copying 3 of 9 tracks"), "{lines:?}");
        assert_eq!(lines[1], "MUSIC/a.flac");
        assert_eq!(lines[2], "1 track converting to FLAC");
        assert_eq!(
            screen_progress_lines(&status(ImportPhase::Mounting)),
            ["Looking at the drive..."]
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
        assert_eq!(status_lines(&partly)[0], "1 track not imported:");
        assert_eq!(
            status_lines(&UsbImportStatus {
                imported: 1,
                ..status(ImportPhase::Cancelled)
            }),
            [
                "Stopped: 1 track imported before the stop; nothing half-copied is left. Import \
                 again to import the rest."
            ]
        );
        // a plan that waits but is not there (it cannot happen on the node) falls back to the
        // phase word instead of panicking
        assert_eq!(status_lines(&status(ImportPhase::Planned)), ["planned"]);
    }
}
