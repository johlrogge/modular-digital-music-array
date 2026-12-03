use crate::args::{Apply, TrackArg};
use crate::ctx::Ctx;
use crate::library::Yes;
use crate::output::{display_error, success_unless};
use crate::stdin::confirm;
use bpaf::Bpaf;
use color_eyre::Result;
use hicli::{Arg, Success};
use library_ipc_client::{
    ConfirmationReason, ContentHash, DedupApplyReport, DedupDisposition, DedupGroup, DedupMember,
    LeftoverFact, UnfinishedMerge,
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

fn dedup_reason_text(reason: ConfirmationReason) -> &'static str {
    match reason {
        ConfirmationReason::DifferentItemIds => "different purchases (item ids)",
        ConfirmationReason::NoItemId => "a copy has no item id",
        ConfirmationReason::SoftDeleted => "a copy is deleted",
    }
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
                let why: Vec<&str> = reasons.iter().map(|r| dedup_reason_text(*r)).collect();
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
fn format_leftover(f: &LeftoverFact) -> String {
    let s = &f.source;
    format!(
        "{} = {}  ({} {} {})",
        f.value.display_name(),
        f.value,
        s.tool,
        s.origin.kind,
        s.version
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

// A default command takes no `# Arguments`; its own wording is a field doc.
#[derive(Debug, PartialEq, Arg)]
pub(crate) struct ScanArgs {
    /// Merge the automatic groups and finish unfinished merges (the others are only listed)
    apply: Apply,
}

/// List duplicate groups and unfinished merges, or merge and finish them with --apply
#[hicli::command(default)]
pub(crate) fn scan(args: ScanArgs, ctx: &Ctx) -> Result<Success> {
    let ScanArgs {
        apply: Apply(apply),
    } = args;
    let library = ctx.node().library()?;
    let report = library.dedup_scan(apply).map_err(display_error)?;
    let failed = report
        .applied
        .as_ref()
        .is_some_and(|a| !a.errors.is_empty());
    if let Some(applied) = &report.applied {
        println!("{}", format_dedup_applied(applied));
        if !report.groups.is_empty() {
            println!("\nLeft for your confirmation:");
        }
    }
    let unfinished = !report.unfinished.is_empty();
    // After `--apply` an empty list is already said by the summary, and a list that
    // holds only unfinished merges says nothing about duplicates.
    let say_groups = !report.groups.is_empty() || !(apply || unfinished);
    if say_groups {
        println!(
            "{}",
            format_dedup_groups(&report.groups, &ctx.command("library dedup"))
        );
        if unfinished {
            println!();
        }
    }
    if unfinished {
        println!("{}", format_unfinished(&report.unfinished, apply));
    }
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

    let report = library
        .dedup_merge(&winner, &losers)
        .map_err(display_error)?;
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

    fn dedup_member(hash: &str, item: Option<&str>) -> DedupMember {
        DedupMember {
            hash: ContentHash::new(format!("sha256:{hash}")),
            title: Some("Espansione".into()),
            album: Some("Part 3 & 4".into()),
            added: Some("2026-09-01T10:00:00+00:00".into()),
            item_id: item.map(str::to_owned),
            deleted: false,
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
                    reasons: vec![ConfirmationReason::DifferentItemIds],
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

    #[test]
    fn unfinished_merges_are_listed_with_their_leftover_facts() {
        use library_ipc_client::{FactSource, MusicValue};
        let u = UnfinishedMerge {
            loser: ContentHash::new("sha256:ec9ce8d0aaaaaaaa"),
            winner: Some(ContentHash::new("sha256:4dfe138ebbbbbbbb")),
            leftovers: vec![
                LeftoverFact {
                    value: MusicValue::HasAlbumArt(music_facts::AlbumArtPresence::Present),
                    source: FactSource::new("mdma-library", "0.1.0", "FilesystemScan"),
                },
                LeftoverFact {
                    value: MusicValue::Format(music_facts::MusicFormat::Flac),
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
