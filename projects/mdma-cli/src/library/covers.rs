use crate::args::Apply;
use crate::ctx::Ctx;
use crate::output::{display_error, success_unless};
use color_eyre::Result;
use hicli::Success;
use library_ipc_client::{CoverSweepCounts, CoverSweepOutcome, CoverSweepReport};
use storage_primitives::ByteSize;

/// The commands that say how to go on, each naming the node the user named.
struct Hints {
    apply: String,
    archive: String,
}

/// The sweep's answer as the user sees it. A dry run says what would be moved and how to
/// move it; an applied sweep says what was moved and where to find it.
fn format_cover_sweep(r: &CoverSweepReport, hints: &Hints) -> String {
    let c = match &r.outcome {
        CoverSweepOutcome::Refused { reason } if r.applied => {
            return format!("Nothing was archived: {reason}");
        }
        CoverSweepOutcome::Refused { reason } => {
            return format!(
                "Cannot tell which covers are unused, so nothing would be archived: {reason}"
            );
        }
        CoverSweepOutcome::Swept(counts) => counts,
    };
    let mut out = format!(
        "{} cover(s) are in use, {} unused but recent (kept for now)",
        c.referenced, c.in_grace
    );
    if c.recordings_layer_absent {
        out.push_str("\nThere is no recordings layer on this node, so no recording uses a cover");
    }
    if r.applied {
        out.push_str(&format!(
            "\nArchived {} cover(s), {}. They are in the archive: {}",
            c.archived,
            ByteSize::new(c.archived_bytes),
            hints.archive
        ));
    } else if c.would_archive == 0 {
        out.push_str("\nNothing to archive");
    } else {
        out.push_str(&format!(
            "\nWould archive {} cover(s), {}. Move them to the archive with: {}",
            c.would_archive,
            ByteSize::new(c.would_archive_bytes),
            hints.apply
        ));
    }
    if c.returned > 0 {
        out.push_str(&format!(
            "\n{} cover(s) came into use while they were moved and stay in the store",
            c.returned
        ));
    }
    if !c.missing_recording_covers.is_empty() {
        out.push_str(&format!(
            "\n{} recording cover(s) are missing from the store; nothing can restore them:",
            c.missing_recording_covers.len()
        ));
        for hash in &c.missing_recording_covers {
            out.push_str(&format!("\n  {hash}"));
        }
    }
    for e in &c.failed {
        out.push_str(&format!("\n  error: {e}"));
    }
    out
}

/// Whether the sweep went wrong: it was refused, or a file could not be moved.
fn went_wrong(r: &CoverSweepReport) -> bool {
    match &r.outcome {
        CoverSweepOutcome::Refused { .. } => true,
        CoverSweepOutcome::Swept(CoverSweepCounts { failed, .. }) => !failed.is_empty(),
    }
}

/// Find the covers nothing uses, and move them to the archive with --apply
///
/// A cover is in use when a track shows it (its own, one it inherits from a merged copy, or
/// its album's) or a recording has it, whether the recording is active or in the bin. A cover
/// younger than 24 hours is kept, so an upload nothing refers to yet is safe. Covers are
/// moved to the archive, never deleted; `mdma library archive` lists them. If the node cannot
/// tell what is in use, nothing is moved and it says why.
///
/// # Arguments
///
/// * `apply` - Move the unused covers to the archive (without it, only report them)
///
/// # Examples
///
/// ```sh
/// mdma library covers sweep
/// mdma library covers sweep --apply
/// ```
#[hicli::command]
pub(crate) fn sweep(apply: Apply, ctx: &Ctx) -> Result<Success> {
    let Apply(apply) = apply;
    let library = ctx.node().library()?;
    let report = library.cover_sweep(apply).map_err(display_error)?;
    let hints = Hints {
        apply: ctx.command("library covers sweep --apply"),
        archive: ctx.command("library archive"),
    };
    println!("{}", format_cover_sweep(&report, &hints));
    Ok(success_unless(went_wrong(&report)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{ctx_named, help, parses, usage_error};
    use pretty_assertions::assert_eq;

    fn hints(ctx: &Ctx) -> Hints {
        Hints {
            apply: ctx.command("library covers sweep --apply"),
            archive: ctx.command("library archive"),
        }
    }

    fn counts() -> CoverSweepCounts {
        CoverSweepCounts {
            referenced: 7,
            in_grace: 2,
            ..Default::default()
        }
    }

    fn dry(counts: CoverSweepCounts) -> CoverSweepReport {
        CoverSweepReport {
            applied: false,
            outcome: CoverSweepOutcome::Swept(counts),
        }
    }

    fn applied(counts: CoverSweepCounts) -> CoverSweepReport {
        CoverSweepReport {
            applied: true,
            outcome: CoverSweepOutcome::Swept(counts),
        }
    }

    fn refused(applied: bool, reason: &str) -> CoverSweepReport {
        CoverSweepReport {
            applied,
            outcome: CoverSweepOutcome::Refused {
                reason: reason.into(),
            },
        }
    }

    #[test]
    fn the_sweep_is_a_command_of_the_covers_group_and_apply_is_a_switch() {
        assert_eq!(
            parses(&["library", "covers", "sweep"]),
            ["library", "covers", "sweep"]
        );
        assert_eq!(
            parses(&["library", "covers", "sweep", "--apply"]),
            ["library", "covers", "sweep"]
        );
        usage_error(&["library", "covers", "sweep", "--force"]);
        usage_error(&["library", "covers", "sweep", "now"]);
        usage_error(&["library", "covers"]);
    }

    #[test]
    fn the_help_says_what_apply_does_and_shows_examples() {
        let help = help(&["library", "covers", "sweep", "--help"]);
        assert!(
            help.contains("Move the unused covers to the archive"),
            "{help}"
        );
        assert!(help.contains("mdma library covers sweep --apply"), "{help}");
    }

    #[test]
    fn a_dry_run_says_what_would_be_moved_and_keeps_the_node_in_the_hint() {
        let r = dry(CoverSweepCounts {
            would_archive: 3,
            would_archive_bytes: 5_000_000,
            ..counts()
        });
        let plain = format_cover_sweep(&r, &hints(&ctx_named(None)));
        assert_eq!(
            plain,
            "7 cover(s) are in use, 2 unused but recent (kept for now)\n\
             Would archive 3 cover(s), 5 MB. Move them to the archive with: \
             mdma library covers sweep --apply"
        );
        let named = format_cover_sweep(&r, &hints(&ctx_named(Some("h.local"))));
        assert!(
            named.ends_with("with: mdma --node h.local library covers sweep --apply"),
            "{named}"
        );
    }

    #[test]
    fn a_dry_run_with_nothing_to_move_gives_no_command() {
        let text = format_cover_sweep(&dry(counts()), &hints(&ctx_named(None)));
        assert_eq!(
            text,
            "7 cover(s) are in use, 2 unused but recent (kept for now)\nNothing to archive"
        );
    }

    #[test]
    fn an_applied_sweep_says_what_was_moved_and_where_to_look_keeping_the_node() {
        let r = applied(CoverSweepCounts {
            archived: 2,
            archived_bytes: 3_000_000,
            returned: 1,
            failed: vec!["boom".into()],
            ..counts()
        });
        let text = format_cover_sweep(&r, &hints(&ctx_named(Some("h.local"))));
        assert_eq!(
            text,
            "7 cover(s) are in use, 2 unused but recent (kept for now)\n\
             Archived 2 cover(s), 3 MB. They are in the archive: mdma --node h.local library archive\n\
             1 cover(s) came into use while they were moved and stay in the store\n  error: boom"
        );
    }

    #[test]
    fn a_refusal_says_why_and_a_dry_run_says_what_it_could_not_tell() {
        let hints = hints(&ctx_named(None));
        assert_eq!(
            format_cover_sweep(&refused(true, "the lineage was not read"), &hints),
            "Nothing was archived: the lineage was not read"
        );
        assert_eq!(
            format_cover_sweep(&refused(false, "the lineage was not read"), &hints),
            "Cannot tell which covers are unused, so nothing would be archived: \
             the lineage was not read"
        );
    }

    #[test]
    fn an_absent_recordings_layer_is_said_not_refused() {
        let r = dry(CoverSweepCounts {
            recordings_layer_absent: true,
            ..counts()
        });
        assert_eq!(
            format_cover_sweep(&r, &hints(&ctx_named(None))),
            "7 cover(s) are in use, 2 unused but recent (kept for now)\n\
             There is no recordings layer on this node, so no recording uses a cover\n\
             Nothing to archive"
        );
        assert!(!went_wrong(&r));
    }

    #[test]
    fn a_refusal_or_a_failed_move_is_a_failed_command() {
        assert!(went_wrong(&refused(false, "why")));
        assert!(went_wrong(&applied(CoverSweepCounts {
            failed: vec!["boom".into()],
            ..counts()
        })));
        assert!(!went_wrong(&applied(counts())));
    }

    #[test]
    fn missing_recording_covers_are_listed() {
        let missing = format!("sha256:{}", "ab".repeat(32));
        let r = dry(CoverSweepCounts {
            missing_recording_covers: vec![missing.parse().unwrap()],
            ..counts()
        });
        let text = format_cover_sweep(&r, &hints(&ctx_named(None)));
        assert!(
            text.ends_with(&format!(
                "\n1 recording cover(s) are missing from the store; nothing can restore them:\n  {missing}"
            )),
            "{text}"
        );
    }
}
