use crate::ctx::Ctx;
use crate::output::interpret_library;
use color_eyre::eyre::eyre;
use color_eyre::Result;
use hicli::Arg;

/// Re-extract and store cover art for tracks that don't have a CoverArtPath fact yet
///
/// Reads embedded artwork from each track's audio blob and writes the image to
/// `/music/cover-art/<hash>.<ext>`. Only tracks without an existing CoverArtPath
/// fact are processed.
#[hicli::command]
pub(crate) fn reindex_covers(ctx: &Ctx) -> Result<()> {
    use library_ipc_client::{IngestResult, LibraryRequest, LibraryResponse};
    let library = ctx.node().library()?;
    let result = interpret_library(
        library.request(&LibraryRequest::ReindexCovers),
        |r| match r {
            LibraryResponse::IngestResult(result) => Some(result),
            _ => None,
        },
    )?;
    match result {
        IngestResult::Success { message, .. } | IngestResult::Pending { message } => {
            println!("{}", message)
        }
        IngestResult::Failure { message } => return Err(eyre!("{}", message)),
    }
    Ok(())
}

/// Manage individual tracks (replace, delete, restore, list orphans)
#[hicli::group]
mod track;

/// Compute track identity hashes (used to find duplicates)
#[hicli::group]
mod identity;

/// Find duplicate tracks (the same audio with different tags or files) and merge them
///
/// Without options, lists the groups: those that can be merged automatically (all
/// copies come from one purchase and none is deleted) first, then those that need
/// your confirmation. The newest copy is kept; its blob stays, the other copies'
/// facts are folded into it (latest value per attribute wins), playlists are
/// rewritten, and the other copies' audio files are moved to the archive (see
/// `mdma library archive`), not deleted. With --deep, the node first computes the
/// missing audio fingerprints (PcmHash), which is how the same purchase arriving two
/// ways (a Bandcamp download and an upload of its AIFF) is recognised, and then merges
/// (implies --apply). That is slow: about half a minute per GB on a Pi. Run it again
/// to resume; Ctrl-C only stops following, the node carries on.
///
/// Needs identity hashes: run `mdma library identity backfill` first.
#[hicli::group]
mod dedup;

/// List the files that duplicate merges moved to the archive
///
/// A merge never deletes the other copies' audio files and cover art: it moves
/// them to `archive/` in the music directory, keeping their layout. Shows how
/// many files the archive holds, their total size, and for each its hash, size
/// and when it was archived. `mdma library archive empty` deletes them for good.
#[hicli::group]
mod archive;

/// The cover store: find the covers nothing uses and archive them
///
/// Covers are kept by the hash of their image in one store, shared by tracks and recordings.
/// A sweep moves the ones nothing refers to into the archive (see `mdma library archive`).
#[hicli::group]
mod covers;

/// Do not ask for confirmation
#[derive(Debug, Clone, Copy, PartialEq, Eq, Arg)]
#[arg(long = "yes", short = 'y')]
pub(crate) struct Yes(pub bool);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::run_arg;

    #[test]
    fn yes_arg_parser_is_a_switch() {
        assert_eq!(run_arg::<Yes>(&[]), Ok(Yes(false)));
        assert_eq!(run_arg::<Yes>(&["--yes"]), Ok(Yes(true)));
        assert_eq!(run_arg::<Yes>(&["-y"]), Ok(Yes(true)));
        assert!(run_arg::<Yes>(&["--maybe"]).is_err());
    }
}
