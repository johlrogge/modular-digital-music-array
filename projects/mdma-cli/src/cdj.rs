//! `mdma cdj stick`: a USB stick a Pioneer CDJ-2000/NXS plays without rekordbox (ADR-045).
//!
//! The laptop path: playlists are resolved through the node as `rekordbox export` does (the
//! same helpers, the same tags), the audio is downloaded as AIFF straight into the stick's
//! staging directory, and `pioneer_export` does the rest. Grid and cues come from the track the
//! node projects (the same source as `rekordbox export`), never re-folded here.

use std::cell::Cell;
use std::collections::HashMap;
use std::path::PathBuf;

use bpaf::Parser;
use chrono::Datelike;
use color_eyre::Result;
use hicli::{Arg, Choice};
use library_ipc_client::ContentHash;
use pioneer_export::{
    build_stick, plan, Day, FsPolicy, KeyNotation, Probes, StageError, StickOptions, StickPlaylist,
    StickTrack,
};

use crate::args::{DryRun, PlaylistArg};
use crate::ctx::Ctx;
use crate::local_complete::complete_playlists;
use crate::rekordbox::{export_tags, resolve_playlist_hashes, union_hashes};
use crate::stdin::resolve_tracks_or_abort;
use crate::transfer::{build_http_client, download_to, export_url_from_node, ExportFormat};

/// Where the stick is mounted (a FAT32 stick: the CDJ-2000 reads nothing else)
#[derive(Debug, Clone, PartialEq, Eq, Arg)]
#[arg(long = "to", metavar = "MOUNT", complete = dirs)]
pub(crate) struct StickMount(pub PathBuf);

/// Replace the PIONEER/ and Contents/ folders of an earlier export on the stick (the players'
/// history on the stick is lost; nothing else on it is touched)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Arg)]
#[arg(long = "replace")]
pub(crate) struct ReplaceStick(pub bool);

/// Leave the waveforms flat instead of analysing the audio (faster)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Arg)]
#[arg(long = "no-waveforms")]
pub(crate) struct NoWaveforms(pub bool);

/// How keys are spelled on the stick
#[derive(Debug, Clone, Copy, PartialEq, Eq, Choice)]
pub(crate) enum KeyNotationChoice {
    /// 8A, 8B (default)
    Camelot,
    /// Letters with flats: Abm, Bb
    Standard,
    /// 6m, 1d
    #[choice(name = "open-key")]
    OpenKey,
}

impl KeyNotationChoice {
    fn notation(self) -> KeyNotation {
        match self {
            Self::Camelot => KeyNotation::Camelot,
            Self::Standard => KeyNotation::Standard,
            Self::OpenKey => KeyNotation::OpenKey,
        }
    }
}

/// How keys are spelled on the stick: camelot, standard or open-key (default: camelot)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Arg)]
#[arg(long = "key-notation", metavar = "NOTATION")]
pub(crate) struct KeyNotationOpt(Option<KeyNotationChoice>);

impl KeyNotationOpt {
    fn notation(self) -> KeyNotation {
        self.0
            .map_or_else(KeyNotation::default, KeyNotationChoice::notation)
    }
}

/// MDMA playlists to put on the stick, in order; each becomes a playlist at the stick's root
#[derive(Debug, Clone, PartialEq, Eq, Arg)]
#[arg(positional = "PLAYLIST", complete = complete_playlists)]
pub(crate) struct AnyPlaylists(pub Vec<PlaylistArg>);

/// At least one playlist, decided at parse time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct StickPlaylists(pub Vec<PlaylistArg>);

impl Arg for StickPlaylists {
    /// `PLAYLIST...`, at least one.
    fn parser() -> impl Parser<Self> {
        <AnyPlaylists as Arg>::parser().parse(|AnyPlaylists(playlists)| {
            if playlists.is_empty() {
                Err("expected at least one PLAYLIST to put on the stick")
            } else {
                Ok(Self(playlists))
            }
        })
    }
}

// Values of `cdj stick`; the playlists are positionals, so they come last.
#[derive(Debug, Clone, PartialEq, Eq, Arg)]
pub(crate) struct StickArgs {
    pub(crate) mount: StickMount,
    pub(crate) replace: ReplaceStick,
    pub(crate) dry_run: DryRun,
    pub(crate) no_waveforms: NoWaveforms,
    pub(crate) key_notation: KeyNotationOpt,
    pub(crate) playlists: StickPlaylists,
}

fn today() -> Day {
    let now = chrono::Local::now();
    Day {
        year: u16::try_from(now.year()).unwrap_or(2000),
        // 1 to 12 and 1 to 31.
        month: now.month() as u8,
        day: now.day() as u8,
    }
}

/// Make a USB stick for Pioneer CDJ-2000/NXS players
///
/// Writes the playlists to a FAT32 stick as a rekordbox-style export (PIONEER/ and Contents/)
/// that the players play without rekordbox: tracks with their tags, key, rating (from energy),
/// beat grid and cues, and the playlists in order. Audio is downloaded from the node as AIFF
/// (at most 48 kHz, 16 or 24 bits; lossy sources are 16-bit); a track of another rate, such as
/// 32 kHz, is skipped and reported. Waveforms are computed from the audio written to the stick
/// (one more read of each file; --no-waveforms keeps them flat, which is faster); a track whose
/// analysis fails gets a flat one and the summary says how many. Keys are written as Camelot
/// (8A) unless --key-notation says standard (Abm) or open-key (6m); the summary names the
/// notation used. There is no artwork yet.
///
/// A stick that already holds an export is only replaced with --replace, and only its PIONEER/
/// and Contents/ folders are touched (a Contents/ that is no export is never deleted); the
/// players' history on the stick is lost. Nothing on the stick changes until everything is
/// downloaded and the export has been built. Use --dry-run to check the stick and the space
/// needed, and see what would happen, without writing.
///
/// # Examples
///
/// ```sh
/// mdma cdj stick friday-set --to /run/media/me/CDJ --dry-run
/// mdma cdj stick friday-set warmup --to /run/media/me/CDJ
/// mdma cdj stick friday-set --to /run/media/me/CDJ --replace
/// ```
#[hicli::command]
pub(crate) fn stick(args: StickArgs, ctx: &Ctx) -> Result<()> {
    let StickArgs {
        mount: StickMount(mount),
        replace: ReplaceStick(replace),
        dry_run: DryRun(dry_run),
        no_waveforms: NoWaveforms(no_waveforms),
        key_notation,
        playlists: StickPlaylists(names),
    } = args;
    let library = ctx.node().library()?;

    // Each playlist's hashes in order, and the union of them, once each.
    let per_playlist = resolve_playlist_hashes(&library, &names)?;
    let all_hashes = union_hashes(&per_playlist);
    if all_hashes.is_empty() {
        color_eyre::eyre::bail!("All specified playlists are empty.");
    }

    let tracks = resolve_tracks_or_abort(&library, all_hashes)?;
    let mut by_hash: HashMap<ContentHash, StickTrack> = HashMap::with_capacity(tracks.len());
    for info in tracks {
        let facts: Vec<(String, String)> = library
            .get_facts(&info.content_hash)
            .map(|(_hash, facts)| facts)
            .unwrap_or_default();
        // The tags the rekordbox export takes, from the same helper.
        let tags = export_tags(&info, &facts);
        by_hash.insert(
            info.content_hash.clone(),
            StickTrack {
                year: tags.year_number(),
                comment: tags.comment.filter(|c| !c.is_empty()),
                genre: tags.genre,
                label: tags.label,
                info,
            },
        );
    }
    let total = by_hash.len();
    let selection: Vec<StickPlaylist> = per_playlist
        .iter()
        .map(|(name, hashes)| {
            let mut tracks = Vec::with_capacity(hashes.len());
            for hash in hashes {
                match by_hash.get(hash) {
                    Some(track) => tracks.push(track.clone()),
                    None => eprintln!(
                        "warning: playlist '{name}': track {} could not be resolved; left out",
                        hash.as_str()
                    ),
                }
            }
            StickPlaylist {
                name: name.clone(),
                tracks,
            }
        })
        .collect();

    // A dry run downloads nothing, so it needs no node to download from.
    let download = if dry_run {
        None
    } else {
        let (node, node_ip) = ctx.node().require_node()?;
        let http = build_http_client(&node, node_ip)?;
        Some((node, http))
    };

    let options = StickOptions {
        replace,
        dry_run,
        // A laptop may know better than the file system check, so it warns; the Pi refuses.
        fs_policy: FsPolicy::Warn,
        today: today(),
        probes: Probes::system(),
        waveforms: !no_waveforms,
        key_notation: key_notation.notation(),
    };
    // The preflight first, and what it found shown before anything is downloaded.
    let planned = plan(&selection, &mount, &options)?;
    for warning in planned.warnings() {
        eprintln!("warning: {warning}");
    }

    let done = Cell::new(0usize);
    let stage = |track: &StickTrack, path: &std::path::Path| -> Result<(), StageError> {
        let Some((node, http)) = &download else {
            return Err(StageError("no node to download from".into()));
        };
        done.set(done.get() + 1);
        eprint!("[{}/{total}] {} ... ", done.get(), track.display_name());
        let url = export_url_from_node(
            node,
            track.hash().as_str(),
            ExportFormat::Aiff.format_param(),
        );
        match download_to(http, &url, path) {
            Ok(size) => {
                eprintln!("OK ({size} bytes)");
                Ok(())
            }
            Err(e) => {
                eprintln!("FAILED ({e})");
                Err(StageError(e.to_string()))
            }
        }
    };

    let report = build_stick(planned, stage)?;
    eprintln!();
    for skipped in &report.skipped {
        eprintln!("skipped {}: {}", skipped.name, skipped.reason);
    }
    for failure in report.waveforms.failures() {
        eprintln!("flat waveform for {}: {}", failure.track, failure.reason);
    }
    print!("{report}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{help, parses, run_arg, usage_error};
    use pretty_assertions::assert_eq;

    #[test]
    fn the_args_are_playlists_a_mount_and_two_flags() {
        let args = run_arg::<StickArgs>(&[
            "--to",
            "/mnt/cdj",
            "--replace",
            "--dry-run",
            "set-1",
            "set_2",
        ])
        .unwrap();
        let names: Vec<&str> = args.playlists.0.iter().map(|p| p.0.as_str()).collect();
        assert_eq!(names, ["set-1", "set_2"]);
        assert_eq!(args.mount.0, PathBuf::from("/mnt/cdj"));
        assert!(args.replace.0 && args.dry_run.0);

        let plain = run_arg::<StickArgs>(&["set-1", "--to", "/mnt/cdj"]).unwrap();
        assert!(!plain.replace.0 && !plain.dry_run.0 && !plain.no_waveforms.0);

        let flat = run_arg::<StickArgs>(&["set-1", "--to", "/mnt/cdj", "--no-waveforms"]).unwrap();
        assert!(flat.no_waveforms.0);
    }

    #[test]
    fn the_key_notation_defaults_to_camelot_and_takes_each_value() {
        let notation = |flags: &[&str]| {
            let mut all = vec!["set-1", "--to", "/mnt/cdj"];
            all.extend_from_slice(flags);
            run_arg::<StickArgs>(&all).unwrap().key_notation.notation()
        };
        assert_eq!(notation(&[]), KeyNotation::Camelot);
        assert_eq!(
            notation(&["--key-notation", "camelot"]),
            KeyNotation::Camelot
        );
        assert_eq!(
            notation(&["--key-notation", "standard"]),
            KeyNotation::Standard
        );
        assert_eq!(
            notation(&["--key-notation", "open-key"]),
            KeyNotation::OpenKey
        );
        assert!(
            run_arg::<StickArgs>(&["set-1", "--to", "/mnt/cdj", "--key-notation", "solfege"])
                .is_err()
        );
        usage_error(&[
            "cdj",
            "stick",
            "set",
            "--to",
            "/mnt/cdj",
            "--key-notation",
            "solfege",
        ]);
    }

    #[test]
    fn the_help_names_the_key_notation_and_its_default() {
        let text = help(&["cdj", "stick", "--help"]);
        for want in [
            "--key-notation",
            "camelot",
            "standard",
            "open-key",
            "default: camelot",
        ] {
            assert!(text.contains(want), "{want}: {text}");
        }
    }

    #[test]
    fn the_stick_command_needs_a_mount_and_valid_playlist_names() {
        assert_eq!(
            parses(&["cdj", "stick", "set", "--to", "/mnt/cdj"]),
            ["cdj", "stick"]
        );
        assert_eq!(
            parses(&["cdj", "stick", "a", "b", "--to", "/mnt/cdj", "--replace"]),
            ["cdj", "stick"]
        );
        usage_error(&["cdj", "stick", "set"]);
        usage_error(&["cdj", "stick", "has space", "--to", "/mnt/cdj"]);
        usage_error(&["cdj"]);
    }

    #[test]
    fn no_playlist_is_a_usage_error() {
        let err = usage_error(&["cdj", "stick", "--to", "/mnt/cdj"]);
        assert!(err.contains("PLAYLIST"), "{err}");
        assert!(run_arg::<StickArgs>(&["--to", "/mnt/cdj"]).is_err());
    }

    #[test]
    fn the_help_explains_replace_and_dry_run_and_gives_examples() {
        let text = help(&["cdj", "stick", "--help"]);
        for want in [
            "--to",
            "--replace",
            "--dry-run",
            "--no-waveforms",
            "PLAYLIST",
            "PIONEER/",
            "Examples:",
            "mdma cdj stick friday-set --to",
        ] {
            assert!(text.contains(want), "{want}: {text}");
        }
        assert!(!text.contains("```"), "{text}");
    }
}
