use crate::args::{HashInput, TrackArg};
use crate::ctx::Ctx;
use crate::output::{display_error, for_each_track};
use crate::stdin::{dedup_hashes, hashes_of_input};
use color_eyre::Result;
use hicli::Arg;

/// Path to the new audio file on the device running the library service
// Stays a String: it is a path on the library service's device, not checked locally.
#[derive(Debug, Clone, PartialEq, Eq, Arg)]
#[arg(positional = "NEW_FILE")]
pub(crate) struct NewFileArg(pub String);

/// Content hash of the old track (prefix accepted, git-style)
#[derive(Debug, Clone, PartialEq, Eq, Arg)]
#[arg(positional = "OLD_HASH")]
pub(crate) struct OldHashArg(pub TrackArg);

#[derive(Debug, Clone, PartialEq, Eq, Arg)]
pub(crate) struct ReplaceArgs {
    pub(crate) old_hash: OldHashArg,
    pub(crate) new_file: NewFileArg,
}

/// Soft-delete a track (hidden from default views; file retained; recoverable)
///
/// The track is in the bin, hidden from list/search results. To undo, use `mdma bin restore
/// <hash>` (`mdma library track restore <hash>` does the same); `mdma bin purge` deletes it for good.
/// Give `-` instead of a hash to soft-delete every track whose hash is read from stdin
/// (each hash once). One line per track; a track that fails is reported on stderr, the
/// rest still run, and the exit code is 1.
///
/// # Examples
///
/// ```sh
/// mdma library track delete abcd1234
/// mdma search --source upload --added=-1 | mdma library track delete -
/// ```
#[hicli::command]
pub(crate) fn delete(hash: HashInput, ctx: &Ctx) -> Result<hicli::Success> {
    let library = ctx.node().library()?;
    let hashes = dedup_hashes(hashes_of_input(hash)?);
    for_each_track(hashes, |ch| {
        library
            .track_delete(ch)
            .map(|()| soft_deleted_message(ctx, ch))
    })
}

/// What a track moved to the bin says, with the command that undoes it (naming the node the user
/// named): the start of its hash is the id `mdma bin ls` shows.
fn soft_deleted_message(ctx: &Ctx, hash: &library_ipc_client::ContentHash) -> String {
    let id: String = hash
        .as_str()
        .strip_prefix("sha256:")
        .unwrap_or(hash.as_str())
        .chars()
        .take(12)
        .collect();
    format!(
        "moved to the bin; restore with `{}`",
        ctx.command(&format!("bin restore {id}"))
    )
}

/// Restore a soft-deleted track (retracts the Deleted fact)
///
/// Give `-` instead of a hash to restore every track whose hash is read from stdin
/// (each hash once). One line per track; a track that fails is reported on stderr, the
/// rest still run, and the exit code is 1.
///
/// # Examples
///
/// ```sh
/// mdma library track restore abcd1234
/// mdma library track orphans | mdma library track restore -
/// ```
#[hicli::command]
pub(crate) fn restore(hash: HashInput, ctx: &Ctx) -> Result<hicli::Success> {
    let library = ctx.node().library()?;
    let hashes = dedup_hashes(hashes_of_input(hash)?);
    for_each_track(hashes, |ch| {
        library
            .track_restore(ch)
            .map(|()| "track restored".to_string())
    })
}

/// Hard-replace an old track with a new file
///
/// Ingests the new file (path must be on the device running the library service),
/// fully retracts all facts for the old track (the old hash stops resolving - gone
/// from search and list, not merely hidden), records a Replaces provenance link on
/// the new track, and rewrites every playlist that referenced the old track.
/// Playlists that still point at the old hash self-heal on read by following the
/// replacement chain (multi-step chains are followed automatically).
///
/// Note: NEW_FILE must be a path accessible by the library service on the device.
/// Place the new file in the inbox directory or another device-local path first.
#[hicli::command]
pub(crate) fn replace(args: ReplaceArgs, ctx: &Ctx) -> Result<()> {
    let ReplaceArgs {
        old_hash: OldHashArg(TrackArg(old_hash)),
        new_file: NewFileArg(new_file),
    } = args;
    let library = ctx.node().library()?;
    let (new_hash, playlists) = library
        .track_replace(&old_hash, &new_file)
        .map_err(display_error)?;
    println!("{} -> {}", old_hash, new_hash.as_str());
    println!("{} playlist(s) rewritten", playlists);
    Ok(())
}

/// List blobs on disk that no live track references (GC candidate list, read-only)
///
/// Reports hard-replace leftovers (reason: "no live facts") and soft-deleted tracks
/// (reason: "deleted"). Use `mdma library track delete`/`restore` for soft-delete management.
#[hicli::command]
pub(crate) fn orphans(ctx: &Ctx) -> Result<()> {
    use library_ipc_client::OrphanReason;

    let library = ctx.node().library()?;
    let orphans = library.track_orphans().map_err(display_error)?;
    if orphans.is_empty() {
        println!("no hidden tracks");
        return Ok(());
    }
    for o in &orphans {
        let hash_short = o
            .content_hash
            .as_str()
            .get(7..15)
            .unwrap_or(o.content_hash.as_str());
        let artist = o.artist.as_deref().unwrap_or("Unknown");
        let title = o.title.as_deref().unwrap_or("Unknown");
        let reason = match &o.reason {
            OrphanReason::Deleted { timestamp } => format!("deleted at {}", timestamp),
            OrphanReason::NoLiveFacts => "no live facts (hard-replace leftover)".to_string(),
        };
        println!("{}  {} - {}  [{}]", hash_short, artist, title, reason);
    }
    Ok(())
}

#[cfg(test)]
mod tests {

    use crate::test_support::{parses, usage_error};

    use pretty_assertions::assert_eq;

    use crate::args::TrackArg;
    use library_ipc_client::ContentHash;

    #[test]
    fn the_soft_delete_hint_repeats_the_node_given_on_the_command_line() {
        use crate::test_support::ctx_named;
        let hash = library_ipc_client::ContentHash::new(format!("sha256:{}", "ab".repeat(32)));
        assert_eq!(
            super::soft_deleted_message(&ctx_named(None), &hash),
            "moved to the bin; restore with `mdma bin restore abababababab`"
        );
        assert_eq!(
            super::soft_deleted_message(&ctx_named(Some("mdma-stage2.local")), &hash),
            "moved to the bin; restore with `mdma --node mdma-stage2.local bin restore abababababab`"
        );
    }

    #[test]
    fn replace_args_parser_reads_old_hash_and_new_file() {
        use super::{NewFileArg, OldHashArg, ReplaceArgs};
        use crate::test_support::run_arg;
        assert_eq!(
            run_arg::<ReplaceArgs>(&["abc12345", "/inbox/new.flac"]),
            Ok(ReplaceArgs {
                old_hash: OldHashArg(TrackArg(ContentHash::new("abc12345"))),
                new_file: NewFileArg("/inbox/new.flac".to_string()),
            })
        );
        let err = run_arg::<ReplaceArgs>(&["nothash", "/inbox/new.flac"]).unwrap_err();
        assert!(err.contains("`OLD_HASH`"), "{err}");
        assert!(err.contains("not a content hash"), "{err}");
        assert!(run_arg::<ReplaceArgs>(&["abc12345"]).is_err());
    }

    #[test]
    fn replace_help_says_the_first_positional_is_the_old_hash() {
        let help = crate::test_support::help(&["library", "track", "replace", "--help"]);
        assert!(help.contains("OLD_HASH"), "{help}");
        assert!(help.contains("Content hash of the old track"), "{help}");
        assert!(help.contains("NEW_FILE"), "{help}");
    }

    // ── track lifecycle parsing ───────────────────────────────────────────────

    #[test]
    fn track_delete_parses_correctly() {
        assert_eq!(
            parses(&["library", "track", "delete", "abc12345"]),
            ["library", "track", "delete"]
        );
    }

    #[test]
    fn track_restore_parses_correctly() {
        assert_eq!(
            parses(&["library", "track", "restore", "abc12345"]),
            ["library", "track", "restore"]
        );
    }

    #[test]
    fn track_replace_parses_correctly() {
        assert_eq!(
            parses(&[
                "library",
                "track",
                "replace",
                "abc12345",
                "/music/inbox/new.flac",
            ]),
            ["library", "track", "replace"]
        );
    }

    #[test]
    fn track_hash_args_must_be_valid_hashes() {
        for (verb, extra) in [
            ("delete", None),
            ("restore", None),
            ("replace", Some("/music/inbox/new.flac")),
        ] {
            for bad in ["abc1234", "ABCD1234", "sha256:abc"] {
                let mut argv = vec!["library", "track", verb, bad];
                argv.extend(extra);
                usage_error(&argv);
            }
        }
    }

    #[test]
    fn track_orphans_parses_correctly() {
        assert_eq!(
            parses(&["library", "track", "orphans"]),
            ["library", "track", "orphans"]
        );
    }
}
