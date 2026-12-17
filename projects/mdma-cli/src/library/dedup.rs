use crate::args::{Apply, TrackArg};
use crate::backfill::{follow_backfill, pause_between_polls, BackfillPort};
use crate::ctx::Ctx;
use crate::library::Yes;
use crate::output::{display_error, success_unless};
use crate::stdin::confirm;
use bpaf::Bpaf;
use color_eyre::Result;
use hicli::{Arg, Success};
use library_ipc_client::{
    ContentHash, DedupApplyReport, DedupDisposition, DedupGroup, DedupMember, DedupScanReport,
    IdentityBackfillScope, IdentityBackfillStart, IdentityBackfillStatus, LeftoverFact,
    UnfinishedMerge,
};
use track_formatter::short_hash;

// Stays `#[derive(Bpaf)]`: `some` makes at least one loser a parse error, which a
// composed struct (zero or more) cannot say.
#[derive(Debug, Clone, PartialEq, Eq, Bpaf, Arg)]
pub(crate) struct MergeArgs {
    #[bpaf(external(Yes::parser))]
    pub(crate) yes: Yes,
    /// The track to keep (prefix accepted, git-style)
    #[bpaf(positional("WINNER"))]
    pub(crate) winner: TrackArg,
    /// The duplicates to merge into it (prefixes accepted)
    #[bpaf(
        positional("LOSERS"),
        some("at least one duplicate to merge is required")
    )]
    pub(crate) losers: Vec<TrackArg>,
}

fn format_dedup_member(role: &str, m: &DedupMember) -> String {
    let title = m.title.as_deref().unwrap_or("Unknown");
    let album = m
        .album
        .as_deref()
        .map(|a| format!("  [{a}]"))
        .unwrap_or_default();
    let added = m
        .added
        .as_deref()
        .map(|a| a.get(..10).unwrap_or(a))
        .unwrap_or("?");
    let item = m.item_id.as_deref().unwrap_or("-");
    let deleted = if m.deleted { "  (deleted)" } else { "" };
    format!(
        "  {role:<5}  {}  {title}{album}  added {added}  item {item}{deleted}",
        short_hash(&m.hash)
    )
}

/// The groups as the user sees them: automatic ones first, each member on a line
/// (`keep` is the winner), and the command that confirms a group that needs it (`dedup` is
/// the dedup command as the user can run it, naming the node they named).
fn format_dedup_groups(groups: &[DedupGroup], dedup: &str) -> String {
    if groups.is_empty() {
        return "No duplicates found".to_string();
    }
    let mut ordered: Vec<&DedupGroup> = groups.iter().collect();
    ordered.sort_by_key(|g| !g.is_automatic());

    let mut out = String::new();
    for g in ordered {
        match &g.disposition {
            DedupDisposition::Automatic => out.push_str("Automatic (merged by --apply)\n"),
            DedupDisposition::NeedsConfirmation { reasons } => {
                let why: Vec<_> = reasons.iter().map(|r| r.describe()).collect();
                out.push_str(&format!("Needs confirmation: {}\n", why.join(", ")));
            }
        }
        for m in &g.members {
            let role = if m.hash == g.winner { "keep" } else { "merge" };
            out.push_str(&format_dedup_member(role, m));
            out.push('\n');
        }
        if !g.is_automatic() {
            let losers: Vec<&str> = g.losers().map(|m| short_hash(&m.hash)).collect();
            out.push_str(&format!(
                "  confirm with: {dedup} merge {} {}\n",
                short_hash(&g.winner),
                losers.join(" ")
            ));
        }
        out.push('\n');
    }
    out.trim_end().to_string()
}

/// One leftover fact: `Attribute = value  (tool origin version)`.
/// A value this build does not know (ADR-053) prints its tag and its JSON as sent.
fn format_leftover(f: &LeftoverFact) -> String {
    let s = &f.source;
    let (attribute, value) = music_facts::display_open(&f.value);
    format!(
        "{attribute} = {value}  ({} {} {})",
        s.tool, s.origin.kind, s.version
    )
}

/// The merges that left their loser indexed, each with the facts that are still live.
/// Empty when there are none. After an `--apply` these are the ones it could not finish.
fn format_unfinished(unfinished: &[UnfinishedMerge], applied: bool) -> String {
    if unfinished.is_empty() {
        return String::new();
    }
    let mut out = String::from(if applied {
        "Still unfinished (see the errors above)\n"
    } else {
        "Unfinished merges (finished by --apply)\n"
    });
    for u in unfinished {
        let whereto = match &u.winner {
            Some(winner) => format!("was merged into {} but", short_hash(winner)),
            None => "is retired, has no live winner and".to_owned(),
        };
        out.push_str(&format!(
            "  {} {whereto} has {} live fact(s) left:\n",
            short_hash(&u.loser),
            u.leftovers.len()
        ));
        for f in &u.leftovers {
            out.push_str(&format!("    {}\n", format_leftover(f)));
        }
    }
    out.trim_end().to_string()
}

fn format_dedup_applied(r: &DedupApplyReport) -> String {
    let mut out = format!(
        "Merged {} track(s), archived {} blob(s)",
        r.merged, r.blobs_archived
    );
    if r.finished > 0 {
        out.push_str(&format!("\nFinished {} unfinished merge(s)", r.finished));
    }
    for e in &r.errors {
        out.push_str(&format!("\n  error: {e}"));
    }
    out
}

/// A refused merge in words: the library's statement of a typed refusal with what to do next
/// (`dedup` is the command that lists the groups); any other failure as the library states it.
fn merge_error(err: library_ipc_client::ClientError, dedup: &str) -> color_eyre::Report {
    use library_ipc_client::{ClientError, MergeRefusal, ProtocolError};
    let ClientError::Protocol(ProtocolError::MergeRefused(refusal)) = &err else {
        return crate::output::library_error(err);
    };
    let hint = match refusal {
        MergeRefusal::NoLosers | MergeRefusal::IntoItself { .. } => {
            "name the copy to keep once, then the copies to merge into it".to_owned()
        }
        MergeRefusal::NoDuplicates { .. }
        | MergeRefusal::NotADuplicate { .. }
        | MergeRefusal::Other { .. } => format!("see '{dedup}' for the groups as they are now"),
    };
    display_error(format!("{refusal}; {hint}"))
}

/// The group that has a member starting with `partial` (a git-style hash prefix):
/// `Ok(None)` when no group does, an error when more than one group does.
fn find_dedup_group<'a>(
    groups: &'a [DedupGroup],
    partial: &ContentHash,
) -> std::result::Result<Option<&'a DedupGroup>, String> {
    // `partial` is already lowercase hex (a parsed `TrackArg`); only the
    // service's member hashes need normalising.
    fn strip(h: &str) -> &str {
        h.strip_prefix("sha256:").unwrap_or(h)
    }
    let partial = strip(partial.as_str());
    let mut matching = groups.iter().filter(|g| {
        g.members
            .iter()
            .any(|m| strip(m.hash.as_str()).to_lowercase().starts_with(partial))
    });
    let found = matching.next();
    if matching.next().is_some() {
        return Err(format!("'{partial}' matches more than one duplicate group"));
    }
    Ok(found)
}

/// Compute missing audio fingerprints on the node first, then merge (implies --apply)
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Arg)]
#[arg(long = "deep")]
pub(crate) struct Deep(pub bool);

// A default command takes no `# Arguments`; its own wording is a field doc.
#[derive(Debug, PartialEq, Arg)]
pub(crate) struct ScanArgs {
    /// Merge the automatic groups and finish unfinished merges (the others are only listed)
    apply: Apply,
    deep: Deep,
}

/// What a scan reported, as the user sees it; whether an apply left errors behind.
fn print_scan_report(
    out: &mut dyn std::io::Write,
    report: &DedupScanReport,
    apply: bool,
    ctx: &Ctx,
) -> Result<bool> {
    let failed = report
        .applied
        .as_ref()
        .is_some_and(|a| !a.errors.is_empty());
    if let Some(applied) = &report.applied {
        writeln!(out, "{}", format_dedup_applied(applied))?;
        if !report.groups.is_empty() {
            writeln!(out, "\nLeft for your confirmation:")?;
        }
    }
    let unfinished = !report.unfinished.is_empty();
    // After `--apply` an empty list is already said by the summary, and a list that
    // holds only unfinished merges says nothing about duplicates.
    let say_groups = !report.groups.is_empty() || !(apply || unfinished);
    if say_groups {
        writeln!(
            out,
            "{}",
            format_dedup_groups(&report.groups, &ctx.command("library dedup"))
        )?;
        if unfinished {
            writeln!(out)?;
        }
    }
    if unfinished {
        writeln!(out, "{}", format_unfinished(&report.unfinished, apply))?;
    }
    Ok(failed)
}

/// `dedup --deep`: have the node compute the missing PcmHashes (following the run),
/// then scan with apply. `Ok(true)` when the exit code should be non-zero: the run was
/// cancelled (nothing is merged) or the apply left errors.
fn run_deep<P: BackfillPort>(
    port: &P,
    out: &mut dyn std::io::Write,
    pause: &dyn Fn(),
    ctx: &Ctx,
) -> Result<bool> {
    use IdentityBackfillStart as Start;
    let deep_command = ctx.command("library dedup --deep");
    let wants_pcm = IdentityBackfillScope {
        include_pcm: true,
        include_duration: false,
        include_spectrum: false,
    };
    writeln!(
        out,
        "Ctrl-C only stops following; the run continues on the node ('{}' stops it).",
        ctx.command("library identity cancel")
    )?;

    // A run without PcmHash may be in the way: let it finish, then ask again.
    let ended = loop {
        match port.identity_backfill(wants_pcm).map_err(display_error)? {
            Start::Started(p) => {
                writeln!(
                    out,
                    "Computing missing audio fingerprints (PcmHash): {} tracks to process",
                    p.total
                )?;
                break follow_backfill(port, out, pause, ctx)?;
            }
            Start::AlreadyRunning(p) if p.scope.include_pcm => {
                writeln!(
                    out,
                    "A run computing PcmHash is already running; following it"
                )?;
                break follow_backfill(port, out, pause, ctx)?;
            }
            Start::AlreadyRunning(_) => {
                writeln!(
                    out,
                    "An identity backfill without PcmHash is already running; \
                     waiting for it to finish before starting the PcmHash run"
                )?;
                follow_backfill(port, out, pause, ctx)?;
            }
        }
    };

    match ended {
        IdentityBackfillStatus::Done(p) => {
            if p.failed > 0 {
                writeln!(
                    out,
                    "{} track(s) could not be hashed{}; '{deep_command}' retries them",
                    p.failed,
                    p.last_error
                        .as_deref()
                        .map(|e| format!(" (last error: {e})"))
                        .unwrap_or_default()
                )?;
            }
        }
        IdentityBackfillStatus::Cancelled(_) => {
            writeln!(
                out,
                "The run was cancelled, so nothing is merged. Its progress is kept: \
                 run '{deep_command}' again to resume."
            )?;
            return Ok(true);
        }
        IdentityBackfillStatus::Failed(p) => {
            return Err(color_eyre::eyre::eyre!(
                "the run stopped: {}; nothing is merged. Fix that and run '{deep_command}' again",
                p.last_error.as_deref().unwrap_or("unknown error")
            ));
        }
        IdentityBackfillStatus::Unknown => {
            return Err(color_eyre::eyre::eyre!(
                "the node reports a backfill state this mdma does not know; upgrade mdma \
                 (nothing is merged)"
            ));
        }
        IdentityBackfillStatus::Idle | IdentityBackfillStatus::Running(_) => {
            return Err(color_eyre::eyre::eyre!(
                "the library service no longer reports the run (restarted?); nothing is merged. \
                 Run '{deep_command}' again"
            ));
        }
    }

    writeln!(out, "Merging duplicates")?;
    let report = port.dedup_scan(true).map_err(display_error)?;
    print_scan_report(out, &report, true, ctx)
}

/// List duplicate groups and unfinished merges, or merge and finish them with --apply
#[hicli::command(default)]
pub(crate) fn scan(args: ScanArgs, ctx: &Ctx) -> Result<Success> {
    let ScanArgs {
        apply: Apply(apply),
        deep: Deep(deep),
    } = args;
    let library = ctx.node().library()?;
    let failed = if deep {
        run_deep(&library, &mut std::io::stdout(), &pause_between_polls, ctx)?
    } else {
        let report = library.dedup_scan(apply).map_err(display_error)?;
        print_scan_report(&mut std::io::stdout(), &report, apply, ctx)?
    };
    Ok(success_unless(failed))
}

/// Merge tracks you have confirmed to be duplicates into a winner
///
/// The other tracks' audio files are moved to the archive. All tracks must be in
/// one duplicate group as listed by `mdma library dedup`.
#[hicli::command]
pub(crate) fn merge(args: MergeArgs, ctx: &Ctx) -> hicli::Outcome<Success> {
    let MergeArgs {
        yes: Yes(yes),
        winner: TrackArg(winner),
        losers,
    } = args;
    let losers: Vec<ContentHash> = losers.into_iter().map(|TrackArg(h)| h).collect();
    let library = ctx.node().library()?;
    if !yes {
        if let Ok(report) = library.dedup_scan(false) {
            // Every prefix must name at most one group before anything is confirmed.
            let mut shown = None;
            for prefix in std::iter::once(&winner).chain(&losers) {
                let group = find_dedup_group(&report.groups, prefix).map_err(display_error)?;
                shown = shown.or(group);
            }
            if let Some(group) = shown {
                let dedup = ctx.command("library dedup");
                println!(
                    "{}\n",
                    format_dedup_groups(std::slice::from_ref(group), &dedup)
                );
            }
        }
        let prompt = format!(
            "Merge {} track(s) into {winner}? Their audio files are moved to the archive. [y/N] ",
            losers.len()
        );
        if !confirm(&prompt)? {
            println!("Aborted");
            return Ok(Success::OK);
        }
    }

    let dedup = ctx.command("library dedup");
    let report = library
        .dedup_merge(&winner, &losers)
        .map_err(|e| merge_error(e, &dedup))?;
    println!("{}", format_dedup_applied(&report));
    Ok(success_unless(!report.errors.is_empty()))
}

#[cfg(test)]
mod tests {
    use super::*;

    use library_ipc_client::{
        ConfirmationReason, ContentHash, DedupApplyReport, DedupDisposition, DedupGroup,
        DedupMember,
    };

    use crate::test_support::{ctx_named, parse, parses, usage_error};

    use pretty_assertions::assert_eq;

    use crate::test_support::run_arg;

    #[test]
    fn a_refused_merge_is_the_library_s_statement_with_what_to_do() {
        use library_ipc_client::{ClientError, MergeRefusal, ProtocolError};
        let said = |r: MergeRefusal| {
            merge_error(ClientError::Protocol(r.into()), "mdma library dedup").to_string()
        };
        let refusal = MergeRefusal::NotADuplicate {
            loser: "sha256:b".into(),
            winner: "sha256:a".into(),
        };
        assert_eq!(
            said(refusal.clone()),
            format!("{refusal}; see 'mdma library dedup' for the groups as they are now")
        );
        assert_eq!(
            said(MergeRefusal::NoLosers),
            format!(
                "{}; name the copy to keep once, then the copies to merge into it",
                MergeRefusal::NoLosers
            )
        );
        assert!(said(MergeRefusal::Other {
            kind: "x".into(),
            message: "different masters".into()
        })
        .starts_with("different masters; see"));
        // Not a merge refusal: as the library states it.
        let purged = ClientError::Protocol(ProtocolError::TrackPurged { hash: "x".into() });
        assert!(merge_error(purged, "d").to_string().contains("purged"));
    }

    #[test]
    fn dedup_words_its_own_apply_help() {
        let help = crate::test_support::help(&["library", "dedup", "--help"]);
        assert!(help.contains("Merge the automatic groups"), "{help}");
        assert!(help.contains("finish unfinished merges"), "{help}");
    }

    #[test]
    fn merge_args_parser_reads_winner_losers_and_yes() {
        let hash = |h: &str| TrackArg(ContentHash::new(h));
        assert_eq!(
            run_arg::<MergeArgs>(&["abc12345", "def45678", "0a1b2c3d"]),
            Ok(MergeArgs {
                yes: Yes(false),
                winner: hash("abc12345"),
                losers: vec![hash("def45678"), hash("0a1b2c3d")],
            })
        );
        assert_eq!(
            run_arg::<MergeArgs>(&["-y", "abc12345", "def45678"]),
            Ok(MergeArgs {
                yes: Yes(true),
                winner: hash("abc12345"),
                losers: vec![hash("def45678")],
            })
        );
    }

    #[test]
    fn merge_args_parser_wants_a_loser_and_valid_hashes() {
        assert!(run_arg::<MergeArgs>(&[]).is_err());
        let err = run_arg::<MergeArgs>(&["abc12345"]).unwrap_err();
        assert!(err.contains("at least one duplicate"), "{err}");
        let err = run_arg::<MergeArgs>(&["abc12345", "nothash"]).unwrap_err();
        assert!(err.contains("not a content hash"), "{err}");
    }

    // ── dedup ─────────────────────────────────────────────────────────────────

    /// The path `mdma library dedup <args>` reaches.
    fn dedup_path(args: &[&str]) -> Vec<&'static str> {
        let mut argv = vec!["library", "dedup"];
        argv.extend_from_slice(args);
        parses(&argv)
    }

    #[test]
    fn dedup_lists_by_default_and_applies_with_the_flag() {
        assert_eq!(dedup_path(&[]), ["library", "dedup"]);
        assert_eq!(dedup_path(&["--apply"]), ["library", "dedup"]);
    }

    #[test]
    fn dedup_merge_takes_a_winner_losers_and_yes() {
        assert_eq!(
            dedup_path(&["merge", "abc12345", "def45678", "0a1b2c3d"]),
            ["library", "dedup", "merge"]
        );
        for flag in ["--yes", "-y"] {
            assert_eq!(
                dedup_path(&["merge", flag, "aaaaaaaa", "bbbbbbbb"]),
                ["library", "dedup", "merge"]
            );
            assert_eq!(
                run_arg::<MergeArgs>(&[flag, "aaaaaaaa", "bbbbbbbb"])
                    .unwrap()
                    .yes,
                Yes(true)
            );
        }
    }

    #[test]
    fn dedup_merge_needs_a_loser_and_does_not_mix_with_apply() {
        usage_error(&["library", "dedup", "merge", "abcdef12"]);
        usage_error(&["library", "dedup", "merge"]);
        usage_error(&[
            "library", "dedup", "--apply", "merge", "aaaaaaaa", "bbbbbbbb",
        ]);
    }

    #[test]
    fn dedup_merge_hashes_must_be_valid_hashes() {
        let merge =
            |winner: &str, loser: &str| parse(&["library", "dedup", "merge", winner, loser]);
        // (`parse` keeps only whether the command line is accepted.)
        for bad in ["abcd123", "ABCD1234"] {
            usage_error(&["library", "dedup", "merge", bad, "bbbbbbbb"]);
            usage_error(&["library", "dedup", "merge", "aaaaaaaa", bad]);
        }
        assert!(merge("aaaaaaaa", "sha256:bbbbbbbb").is_ok());
    }

    // ── dedup --deep ──────────────────────────────────────────────────────────

    use crate::test_support::{failure_text, progress, FakeLibrary};

    #[test]
    fn deep_parses_alone_and_with_apply() {
        assert_eq!(dedup_path(&["--deep"]), ["library", "dedup"]);
        assert_eq!(dedup_path(&["--deep", "--apply"]), ["library", "dedup"]);
        assert_eq!(
            run_arg::<ScanArgs>(&["--deep"]),
            Ok(ScanArgs {
                apply: Apply(false),
                deep: Deep(true)
            })
        );
        assert_eq!(
            run_arg::<ScanArgs>(&["--deep", "--apply"]),
            Ok(ScanArgs {
                apply: Apply(true),
                deep: Deep(true)
            })
        );
        assert_eq!(
            run_arg::<ScanArgs>(&[]),
            Ok(ScanArgs {
                apply: Apply(false),
                deep: Deep(false)
            })
        );
    }

    #[test]
    fn dedup_help_explains_what_deep_does() {
        let help = crate::test_support::help(&["library", "dedup", "--help"]);
        // (the help wraps its lines)
        let help = help.split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(help.contains("--deep"), "{help}");
        assert!(help.contains("missing audio fingerprints"), "{help}");
        assert!(help.contains("about half a minute per GB"), "{help}");
    }

    #[test]
    fn the_reason_for_no_item_id_says_no_copy_has_one() {
        assert_eq!(
            ConfirmationReason::NoItemId.describe(),
            "no copy has a purchase id"
        );
    }

    fn start_pcm(total: usize) -> IdentityBackfillStart {
        IdentityBackfillStart::Started(progress(true, total, 0, 0))
    }

    fn deep(library: &FakeLibrary) -> (Result<bool>, String) {
        let mut out = Vec::new();
        let result = run_deep(library, &mut out, &|| {}, &ctx_named(None));
        (result, String::from_utf8(out).unwrap())
    }

    fn merged_report() -> library_ipc_client::DedupScanReport {
        library_ipc_client::DedupScanReport {
            groups: vec![],
            applied: Some(DedupApplyReport {
                merged: 2,
                blobs_archived: 2,
                ..Default::default()
            }),
            unfinished: vec![],
        }
    }

    #[test]
    fn deep_hashes_then_scans_with_apply() {
        let library = FakeLibrary::default();
        library.starts.borrow_mut().push_back(start_pcm(3));
        library.statuses.borrow_mut().extend([
            Ok(IdentityBackfillStatus::Running(progress(true, 3, 1, 0))),
            Ok(IdentityBackfillStatus::Done(progress(true, 3, 3, 0))),
        ]);
        library.scans.borrow_mut().push_back(merged_report());

        let (result, out) = deep(&library);

        assert_eq!(result.unwrap(), false);
        assert_eq!(
            *library.calls.borrow(),
            ["backfill pcm=true", "status", "status", "scan apply=true"]
        );
        let at = |s: &str| out.find(s).unwrap_or_else(|| panic!("{s:?} in {out}"));
        assert!(at("3 tracks to process") < at("Running (AudioHash + PcmHash): 1/3"));
        assert!(at("Running") < at("Done (AudioHash + PcmHash): 3/3"));
        assert!(at("Done") < at("Merged 2 track(s), archived 2 blob(s)"));
    }

    #[test]
    fn deep_says_that_ctrl_c_only_stops_following() {
        let library = FakeLibrary::default();
        library.starts.borrow_mut().push_back(start_pcm(1));
        library
            .statuses
            .borrow_mut()
            .push_back(Ok(IdentityBackfillStatus::Done(progress(true, 1, 1, 0))));
        library.scans.borrow_mut().push_back(merged_report());
        let (_, out) = deep(&library);
        assert!(
            out.contains(
                "Ctrl-C only stops following; the run continues on the node \
                 ('mdma library identity cancel' stops it)"
            ),
            "{out}"
        );
    }

    #[test]
    fn deep_waits_for_a_running_job_without_pcm_then_starts_its_own() {
        let library = FakeLibrary::default();
        library.starts.borrow_mut().extend([
            IdentityBackfillStart::AlreadyRunning(progress(false, 5, 0, 0)),
            start_pcm(3),
        ]);
        library.statuses.borrow_mut().extend([
            Ok(IdentityBackfillStatus::Running(progress(false, 5, 2, 0))),
            Ok(IdentityBackfillStatus::Done(progress(false, 5, 5, 0))),
            Ok(IdentityBackfillStatus::Done(progress(true, 3, 3, 0))),
        ]);
        library.scans.borrow_mut().push_back(merged_report());

        let (result, out) = deep(&library);

        assert_eq!(result.unwrap(), false);
        assert_eq!(
            *library.calls.borrow(),
            [
                "backfill pcm=true",
                "status",
                "status",
                "backfill pcm=true",
                "status",
                "scan apply=true"
            ]
        );
        assert!(out.contains("without PcmHash is already running"), "{out}");
    }

    #[test]
    fn deep_follows_a_running_job_that_already_computes_pcm() {
        let library = FakeLibrary::default();
        library
            .starts
            .borrow_mut()
            .push_back(IdentityBackfillStart::AlreadyRunning(progress(
                true, 3, 1, 0,
            )));
        library
            .statuses
            .borrow_mut()
            .push_back(Ok(IdentityBackfillStatus::Done(progress(true, 3, 3, 0))));
        library.scans.borrow_mut().push_back(merged_report());

        let (result, _) = deep(&library);

        assert_eq!(result.unwrap(), false);
        assert_eq!(
            *library.calls.borrow(),
            ["backfill pcm=true", "status", "scan apply=true"]
        );
    }

    #[test]
    fn a_cancelled_run_is_not_applied_and_says_how_to_resume() {
        let library = FakeLibrary::default();
        library.starts.borrow_mut().push_back(start_pcm(3));
        library
            .statuses
            .borrow_mut()
            .push_back(Ok(IdentityBackfillStatus::Cancelled(progress(
                true, 3, 1, 0,
            ))));

        let (result, out) = deep(&library);

        assert_eq!(result.unwrap(), true, "exits non-zero");
        assert_eq!(
            *library.calls.borrow(),
            ["backfill pcm=true", "status"],
            "no scan"
        );
        assert!(
            out.contains("run 'mdma library dedup --deep' again"),
            "{out}"
        );
    }

    #[test]
    fn a_state_the_cli_does_not_know_is_its_own_failure_without_a_scan() {
        let library = FakeLibrary::default();
        library.starts.borrow_mut().push_back(start_pcm(3));
        library
            .statuses
            .borrow_mut()
            .push_back(Ok(IdentityBackfillStatus::Unknown));

        let (result, _) = deep(&library);

        assert_eq!(
            failure_text(result),
            "the node reports a backfill state this mdma does not know; upgrade mdma \
             (nothing is merged)"
        );
        assert_eq!(*library.calls.borrow(), ["backfill pcm=true", "status"]);
    }

    #[test]
    fn a_run_the_node_no_longer_reports_is_a_failure_without_a_scan() {
        let library = FakeLibrary::default();
        library.starts.borrow_mut().push_back(start_pcm(3));
        library
            .statuses
            .borrow_mut()
            .push_back(Ok(IdentityBackfillStatus::Idle));

        let (result, _) = deep(&library);

        let text = failure_text(result);
        assert!(text.contains("no longer reports the run"), "{text}");
        assert_eq!(*library.calls.borrow(), ["backfill pcm=true", "status"]);
    }

    #[test]
    fn deep_losing_contact_is_a_failure_without_a_scan() {
        let library = FakeLibrary::default();
        library.starts.borrow_mut().push_back(start_pcm(3));
        library
            .statuses
            .borrow_mut()
            .extend((0..5).map(|_| Err("timed out".to_string())));

        let (result, _) = deep(&library);

        assert_eq!(
            failure_text(result),
            "Lost contact with the library service (timed out); \
             check later with 'mdma library identity status'"
        );
        assert!(!library.calls.borrow().iter().any(|c| c.starts_with("scan")));
    }

    #[test]
    fn hash_failures_are_counted_and_shown_but_do_not_stop_the_merge() {
        let library = FakeLibrary::default();
        library.starts.borrow_mut().push_back(start_pcm(3));
        library
            .statuses
            .borrow_mut()
            .push_back(Ok(IdentityBackfillStatus::Done(progress(true, 3, 3, 2))));
        library.scans.borrow_mut().push_back(merged_report());

        let (result, out) = deep(&library);

        assert_eq!(result.unwrap(), false);
        assert!(out.contains("3/3 tracks, 2 failed"), "{out}");
        assert!(
            out.contains("2 track(s) could not be hashed (last error: boom)"),
            "{out}"
        );
        assert_eq!(library.calls.borrow().last().unwrap(), "scan apply=true");
    }

    #[test]
    fn deep_lists_what_needs_confirmation_with_its_merge_command_then_unfinished_merges() {
        use library_ipc_client::{FactSource, MusicValue};
        let library = FakeLibrary::default();
        library.starts.borrow_mut().push_back(start_pcm(1));
        library
            .statuses
            .borrow_mut()
            .push_back(Ok(IdentityBackfillStatus::Done(progress(true, 1, 1, 0))));
        library
            .scans
            .borrow_mut()
            .push_back(library_ipc_client::DedupScanReport {
                groups: vec![dedup_group(
                    "bbbbbbbbbbbbbbbb",
                    "cccccccccccccccc",
                    DedupDisposition::NeedsConfirmation {
                        reasons: vec![ConfirmationReason::NoItemId.into()],
                    },
                )],
                applied: merged_report().applied,
                unfinished: vec![UnfinishedMerge {
                    loser: ContentHash::new("sha256:ec9ce8d0aaaaaaaa"),
                    winner: Some(ContentHash::new("sha256:4dfe138ebbbbbbbb")),
                    leftovers: vec![LeftoverFact {
                        value: MusicValue::HasAlbumArt(music_facts::AlbumArtPresence::Present)
                            .into(),
                        source: FactSource::new("mdma-library", "0.1.0", "FilesystemScan"),
                    }],
                }],
            });

        let (result, out) = deep(&library);

        assert_eq!(result.unwrap(), false);
        let at = |s: &str| out.find(s).unwrap_or_else(|| panic!("{s:?} in {out}"));
        assert!(at("Merged 2 track(s)") < at("Left for your confirmation:"));
        assert!(
            at("Left for your confirmation:") < at("Needs confirmation: no copy has a purchase id")
        );
        assert!(
            at("confirm with: mdma library dedup merge bbbbbbbbbbbb cccccccccccc")
                < at("Still unfinished")
        );
    }

    #[test]
    fn deep_exits_non_zero_when_the_apply_leaves_errors() {
        let library = FakeLibrary::default();
        library.starts.borrow_mut().push_back(start_pcm(1));
        library
            .statuses
            .borrow_mut()
            .push_back(Ok(IdentityBackfillStatus::Done(progress(true, 1, 1, 0))));
        library
            .scans
            .borrow_mut()
            .push_back(library_ipc_client::DedupScanReport {
                applied: Some(DedupApplyReport {
                    errors: vec!["boom".into()],
                    ..Default::default()
                }),
                ..merged_report()
            });
        assert!(deep(&library).0.unwrap());
    }

    fn dedup_member(hash: &str, item: Option<&str>) -> DedupMember {
        DedupMember {
            hash: ContentHash::new(format!("sha256:{hash}")),
            title: Some("Espansione".into()),
            album: Some("Part 3 & 4".into()),
            added: Some("2026-09-01T10:00:00+00:00".into()),
            item_id: item.map(str::to_owned),
            deleted: false,
            artist: None,
            format: None,
            audio: Default::default(),
            usage: None,
            preselected: false,
        }
    }

    fn dedup_group(winner: &str, loser: &str, disposition: DedupDisposition) -> DedupGroup {
        DedupGroup {
            members: vec![
                dedup_member(winner, Some("p1")),
                dedup_member(loser, Some("p1")),
            ],
            winner: ContentHash::new(format!("sha256:{winner}")),
            disposition,
        }
    }

    #[test]
    fn dedup_listing_puts_automatic_groups_first_and_says_how_to_confirm_the_rest() {
        let groups = [
            dedup_group(
                "bbbbbbbbbbbbbbbb",
                "cccccccccccccccc",
                DedupDisposition::NeedsConfirmation {
                    reasons: vec![ConfirmationReason::DifferentItemIds.into()],
                },
            ),
            dedup_group(
                "aaaaaaaaaaaaaaaa",
                "dddddddddddddddd",
                DedupDisposition::Automatic,
            ),
        ];

        let text = format_dedup_groups(&groups, "mdma library dedup");
        let dedup = ctx_named(Some("h.local")).command("library dedup");
        let named = format_dedup_groups(&groups, &dedup);
        assert!(
            named.contains("confirm with: mdma --node h.local library dedup merge bbbbbbbbbbbb"),
            "{named}"
        );

        let auto = text.find("Automatic").unwrap();
        let confirm = text
            .find("Needs confirmation: different purchases")
            .unwrap();
        assert!(auto < confirm, "{text}");
        assert!(text.contains("keep   aaaaaaaaaaaa"), "{text}");
        assert!(text.contains("merge  dddddddddddd"), "{text}");
        assert!(text.contains("added 2026-09-01"), "{text}");
        assert!(
            text.contains("confirm with: mdma library dedup merge bbbbbbbbbbbb cccccccccccc"),
            "{text}"
        );
        assert_eq!(
            text.matches("confirm with").count(),
            1,
            "automatic groups need no confirmation: {text}"
        );
        assert_eq!(format_dedup_groups(&[], ""), "No duplicates found");
    }

    #[test]
    fn dedup_applied_summary_lists_errors() {
        let r = DedupApplyReport {
            merged: 2,
            blobs_archived: 1,
            errors: vec!["boom".into()],
            finished: 0,
        };
        assert_eq!(
            format_dedup_applied(&r),
            "Merged 2 track(s), archived 1 blob(s)\n  error: boom"
        );
    }

    #[test]
    fn dedup_applied_summary_counts_finished_merges() {
        let r = DedupApplyReport {
            finished: 1,
            ..Default::default()
        };
        assert_eq!(
            format_dedup_applied(&r),
            "Merged 0 track(s), archived 0 blob(s)\nFinished 1 unfinished merge(s)"
        );
    }

    /// A leftover of a kind this build does not know decodes from the wire (it used to fail
    /// the whole scan reply) and is listed by its tag.
    #[test]
    fn a_leftover_of_an_unknown_kind_decodes_and_prints_its_tag() {
        let json = r#"{"value":{"t":"recordings.take","v":{"n":1}},"source":{"tool":"mdma-usb","version":"1.0.0","origin":{"type":"Import"}}}"#;
        let leftover: LeftoverFact = serde_json::from_str(json).unwrap();
        let line = format_leftover(&leftover);
        assert!(
            line.starts_with(r#"recordings.take = {"n":1}  (mdma-usb "#),
            "{line}"
        );
    }

    #[test]
    fn unfinished_merges_are_listed_with_their_leftover_facts() {
        use library_ipc_client::{FactSource, MusicValue};
        let u = UnfinishedMerge {
            loser: ContentHash::new("sha256:ec9ce8d0aaaaaaaa"),
            winner: Some(ContentHash::new("sha256:4dfe138ebbbbbbbb")),
            leftovers: vec![
                LeftoverFact {
                    value: MusicValue::HasAlbumArt(music_facts::AlbumArtPresence::Present).into(),
                    source: FactSource::new("mdma-library", "0.1.0", "FilesystemScan"),
                },
                LeftoverFact {
                    value: MusicValue::Format(music_facts::MusicFormat::Flac).into(),
                    source: FactSource::new("mdma-library", "0.4.0", "Unknown"),
                },
            ],
        };
        let listing = format_unfinished(std::slice::from_ref(&u), false);
        assert!(
            listing.starts_with("Unfinished merges (finished by --apply)\n"),
            "{listing}"
        );
        assert!(
            listing.contains("ec9ce8d0aaaa was merged into 4dfe138ebbbb but has 2 live fact(s)"),
            "{listing}"
        );
        assert!(
            listing.contains("    HasAlbumArt = yes  (mdma-library FilesystemScan 0.1.0)"),
            "{listing}"
        );
        // After an apply that did not finish them, it does not promise --apply again.
        let after = format_unfinished(std::slice::from_ref(&u), true);
        assert!(after.starts_with("Still unfinished"), "{after}");
        assert!(!after.contains("finished by --apply"), "{after}");
        // A chain that loops has no winner to name.
        let orphan = UnfinishedMerge {
            winner: None,
            ..u.clone()
        };
        let text = format_unfinished(&[orphan], false);
        assert!(
            text.contains("ec9ce8d0aaaa is retired, has no live winner and has 2 live fact(s)"),
            "{text}"
        );
        assert_eq!(format_unfinished(&[], false), "");
    }

    #[test]
    fn dedup_group_is_found_by_a_hash_prefix_with_or_without_sha256() {
        let groups = [dedup_group(
            "abcdef0123",
            "fedcba9876",
            DedupDisposition::Automatic,
        )];
        assert!(find_dedup_group(&groups, &hash("abcd")).unwrap().is_some());
        assert!(find_dedup_group(&groups, &hash("sha256:fedc"))
            .unwrap()
            .is_some());
        assert!(find_dedup_group(&groups, &hash("0000")).unwrap().is_none());
    }

    fn hash(s: &str) -> ContentHash {
        ContentHash::new(s)
    }

    #[test]
    fn a_hash_prefix_that_matches_two_groups_is_an_error() {
        let groups = [
            dedup_group("abcdef0123", "fedcba9876", DedupDisposition::Automatic),
            dedup_group("abcd001122", "112233aabb", DedupDisposition::Automatic),
        ];
        assert!(find_dedup_group(&groups, &hash("abcd")).is_err());
        // Long enough to tell them apart, and a prefix of two members of one group.
        assert_eq!(
            find_dedup_group(&groups, &hash("abcdef"))
                .unwrap()
                .unwrap()
                .winner,
            groups[0].winner
        );
        assert!(find_dedup_group(&groups, &hash("112")).unwrap().is_some());
    }
}
