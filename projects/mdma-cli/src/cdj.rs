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
use library_ipc_client::{
    ContentHash, LayerName, OpaqueValue, ServiceFactList, ServiceKey, TrackInfo,
};
use mdma_client::LibraryBackend;
use pioneer_export::{
    build_stick, plan, Day, FsPolicy, KeyNotation, Placed, Probes, StageError, StickOptions,
    StickPlaylist, StickTrack,
};
use storage_primitives::fs::{volume_of, Volume, VolumeId};
use storage_primitives::{Placement, PlacementFact, PLACEMENT_NAMESPACE};

use crate::args::{DryRun, PlaylistArg};
use crate::ctx::Ctx;
use crate::local_complete::complete_playlists;
use crate::origins::stick_source;
use crate::rekordbox::{resolve_playlist_hashes, union_hashes, warn_if_node_lacks_tags};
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

/// Write every track again, even those the library remembers on this stick (it keeps a track
/// whose file is still there with the size it was written with; that is a guess, and this is
/// the way out of it)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Arg)]
#[arg(long = "force")]
pub(crate) struct ForceStick(pub bool);

/// Leave the waveforms flat instead of analysing the audio (faster)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Arg)]
#[arg(long = "no-waveforms")]
pub(crate) struct NoWaveforms(pub bool);

/// Leave the tracks without artwork instead of fetching their covers (faster)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Arg)]
#[arg(long = "no-artwork")]
pub(crate) struct NoArtwork(pub bool);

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
    pub(crate) force: ForceStick,
    pub(crate) dry_run: DryRun,
    pub(crate) no_waveforms: NoWaveforms,
    pub(crate) no_artwork: NoArtwork,
    pub(crate) key_notation: KeyNotationOpt,
    pub(crate) playlists: StickPlaylists,
}

/// Where the node serves the cover of `track`, picked as the console picks it: the cover
/// store's route when the image hash is known, else the legacy per-track route, else none.
fn cover_url(node: &str, track: &TrackInfo) -> Option<String> {
    let path = match (&track.cover, &track.cover_art_path) {
        (Some(cover), _) => format!("/covers/{}", cover.hex()),
        (None, Some(_)) => format!("/cover/{}", track.content_hash.as_str()),
        (None, None) => return None,
    };
    Some(format!("http://{node}{path}"))
}

/// The bytes at `url`; a 404 is a track without a cover, not an error.
fn fetch_cover(http: &reqwest::blocking::Client, url: &str) -> Result<Option<Vec<u8>>, String> {
    let response = http.get(url).send().map_err(|e| e.to_string())?;
    let status = response.status();
    if status == reqwest::StatusCode::NOT_FOUND {
        return Ok(None);
    }
    if !status.is_success() {
        return Err(format!("{url}: {status}"));
    }
    response
        .bytes()
        .map(|bytes| Some(bytes.to_vec()))
        .map_err(|e| e.to_string())
}

/// The key of the placement on `volume`: one per volume.
fn placement_key(volume: &VolumeId) -> Result<ServiceKey, String> {
    ServiceKey::new(PlacementFact::key(volume)).map_err(|e| e.to_string())
}

/// What the library remembers of the file of a track on `volume`, when its current value of the
/// volume's key reads as a placement. A fact that does not (another version's, or damaged) is
/// nothing remembered.
fn remembered_on(facts: &ServiceFactList, volume: &VolumeId) -> Option<Placement> {
    let key = placement_key(volume).ok()?;
    facts
        .iter()
        .find(|(fact_key, _)| *fact_key == key)
        .and_then(|(_, value)| {
            serde_json::from_value::<PlacementFact>(value.as_json().clone()).ok()
        })
        .map(|fact| fact.placement)
}

/// The fact that records `placed` on `volume`: the placement, and the volume's label for people.
fn placement_fact(volume: &Volume, placed: &Placed) -> Result<(ServiceKey, OpaqueValue), String> {
    let fact = PlacementFact {
        placement: placed.placement.clone(),
        volume_label: volume.label.clone(),
    };
    Ok((
        placement_key(&volume.id)?,
        OpaqueValue::from_serialize(&fact).map_err(|e| e.to_string())?,
    ))
}

/// The placements the library remembers on `volume`, by track. A library that cannot say (a node
/// from before the request) is a warning and nothing remembered: every track is written.
fn remembered_placements(
    library: &LibraryBackend,
    hashes: &[ContentHash],
    volume: &VolumeId,
) -> HashMap<ContentHash, Placement> {
    let mut remembered = HashMap::new();
    for hash in hashes {
        match library.get_service_facts(hash, PLACEMENT_NAMESPACE, LayerName::default()) {
            Ok(facts) => {
                if let Some(placement) = remembered_on(&facts, volume) {
                    remembered.insert(hash.clone(), placement);
                }
            }
            Err(e) => {
                eprintln!(
                    "warning: cannot ask the library what is on the stick ({e}); \
                     every track is written"
                );
                return HashMap::new();
            }
        }
    }
    remembered
}

/// Remember where each track written (or moved) went. Best effort: the stick is written, and a
/// fact that cannot be is a warning (the next export then writes that track again).
fn record_placements(library: &LibraryBackend, volume: &Volume, placements: &[Placed]) {
    let source = stick_source();
    let mut failed = 0usize;
    for placed in placements {
        let written = placement_fact(volume, placed).and_then(|(key, value)| {
            library
                .write_service_fact_as(&placed.hash, &key, value, &source)
                .map_err(|e| e.to_string())
        });
        if let Err(e) = written {
            if failed == 0 {
                eprintln!("warning: cannot remember where a track went: {e}");
            }
            failed += 1;
        }
    }
    if failed > 0 {
        eprintln!(
            "warning: {failed} of {} placement(s) not remembered; a later export writes those tracks again",
            placements.len()
        );
    }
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
/// (one more read of each file, peak and bands of the mono sum (L+R)/2 as rekordbox draws
/// them; --no-waveforms keeps them flat, which is faster); a track whose
/// analysis fails gets a flat one and the summary says how many. Keys are written as Camelot
/// (8A) unless --key-notation says standard (Abm) or open-key (6m); the summary names the
/// notation used. Each track's cover is fetched from the node and put on the stick as a 240 by
/// 240 JPEG (centre-cropped); a track without a cover, or with one that cannot be used, has no
/// artwork and the summary counts both. --no-artwork skips the covers. A track with a BPM but no
/// beat grid shows its BPM on the players. A track already on the stick (the library remembers
/// where it put it, by the stick's volume serial) is kept when its file has the size it was
/// written with and is not modified since, judged from metadata alone, and is not downloaded,
/// converted or written again; --force writes every track. A stick is told apart by its volume
/// serial (on macOS the volume UUID, which is not the same text), so the same stick used from
/// another kind of computer is another stick to the library and is written once in full.
///
/// A stick that already holds an export is only replaced with --replace, and only its PIONEER/
/// and Contents/ folders are touched (a Contents/ that is no export is never deleted); the
/// players' history on the stick is lost. Nothing on the stick changes until everything is
/// downloaded and the export has been built. Use --dry-run to check the stick and the space
/// needed, and see what would happen, without writing.
///
/// A track already on the stick is not downloaded, converted or written again: the library
/// remembers where each exported track went on a stick (told apart by its volume serial, not its
/// label) and what it was made with, and an export keeps the file when it is still there with the
/// size it was written with and has not been modified since. That is judged from the file's
/// metadata alone, never by reading it, so it is a guess: --force writes every track again
/// (and remembers them afresh) if you do not trust it. A stick exported before this was
/// remembered writes everything once. The summary, and --dry-run, count the tracks kept and the
/// ones written. The files of tracks no longer in the export are removed with the old
/// PIONEER/ and Contents/.
///
/// # Examples
///
/// ```sh
/// mdma cdj stick friday-set --to /run/media/me/CDJ --dry-run
/// mdma cdj stick friday-set warmup --to /run/media/me/CDJ
/// mdma cdj stick friday-set --to /run/media/me/CDJ --replace
/// mdma cdj stick friday-set --to /run/media/me/CDJ --replace --force
/// ```
#[hicli::command]
pub(crate) fn stick(args: StickArgs, ctx: &Ctx) -> Result<()> {
    let StickArgs {
        mount: StickMount(mount),
        replace: ReplaceStick(replace),
        force: ForceStick(force),
        dry_run: DryRun(dry_run),
        no_waveforms: NoWaveforms(no_waveforms),
        no_artwork: NoArtwork(no_artwork),
        key_notation,
        playlists: StickPlaylists(names),
    } = args;
    let library = ctx.node().library()?;
    warn_if_node_lacks_tags(&library);

    // Each playlist's hashes in order, and the union of them, once each.
    let per_playlist = resolve_playlist_hashes(&library, &names)?;
    let all_hashes = union_hashes(&per_playlist);
    if all_hashes.is_empty() {
        color_eyre::eyre::bail!("All specified playlists are empty.");
    }

    let tracks = resolve_tracks_or_abort(&library, all_hashes)?;
    // A dry run downloads nothing, so it needs no node to download from.
    let download = if dry_run {
        None
    } else {
        let (node, node_ip) = ctx.node().require_node()?;
        let http = build_http_client(&node, node_ip)?;
        Some((node, http))
    };
    // Which stick this is, told from its own serial (two sticks may share a label), and what the
    // library remembers of earlier exports to it. Without a serial nothing is kept or remembered.
    let volume = match volume_of(&mount) {
        Ok(Some(volume)) => Some(volume),
        Ok(None) => {
            eprintln!(
                "warning: cannot tell which stick {} is (it has no volume serial the system gives); nothing is kept from an earlier export and nothing is remembered",
                mount.display()
            );
            None
        }
        Err(e) => {
            eprintln!(
                "warning: cannot read the volume of {}: {e}",
                mount.display()
            );
            None
        }
    };
    let remembered = volume.as_ref().map_or_else(HashMap::new, |volume| {
        let hashes: Vec<ContentHash> = tracks.iter().map(|t| t.content_hash.clone()).collect();
        remembered_placements(&library, &hashes, &volume.id)
    });
    let mut by_hash: HashMap<ContentHash, StickTrack> = HashMap::with_capacity(tracks.len());
    for info in tracks {
        // The cover, unless asked not to or nothing is downloaded. A cover that cannot be
        // fetched is a warning: the track goes on the stick without artwork.
        let cover = match (&download, no_artwork) {
            (Some((node, http)), false) => cover_url(node, &info).and_then(|url| {
                fetch_cover(http, &url).unwrap_or_else(|e| {
                    eprintln!(
                        "warning: no artwork for {}: {e}",
                        info.content_hash.as_str()
                    );
                    None
                })
            }),
            _ => None,
        };
        let hash = info.content_hash.clone();
        let placed = remembered.get(&hash).cloned();
        by_hash.insert(
            hash,
            StickTrack {
                cover,
                placed,
                ..StickTrack::tagged(info)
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

    let options = StickOptions {
        replace,
        dry_run,
        // A laptop may know better than the file system check, so it warns; the Pi refuses.
        fs_policy: FsPolicy::Warn,
        today: today(),
        probes: Probes::system(),
        waveforms: !no_waveforms,
        artwork: !no_artwork,
        key_notation: key_notation.notation(),
        force,
    };
    // The preflight first, and what it found shown before anything is downloaded.
    let planned = plan(&selection, &mount, &options)?;
    for warning in planned.warnings() {
        eprintln!("warning: {warning}");
    }
    // What stays on the stick is not downloaded.
    let total = total.saturating_sub(planned.report().reused);

    let done = Cell::new(0usize);
    let stage = |track: &StickTrack, path: &std::path::Path| -> Result<(), StageError> {
        let Some((node, http)) = &download else {
            return Err(StageError("no node to download from".into()));
        };
        done.set(done.get() + 1);
        // A kept file that could not be read is downloaded after all: the count follows.
        eprint!(
            "[{}/{}] {} ... ",
            done.get(),
            total.max(done.get()),
            track.display_name()
        );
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
    if let Some(volume) = &volume {
        record_placements(&library, volume, &report.placements);
    }
    for skipped in &report.skipped {
        eprintln!("skipped {}: {}", skipped.name, skipped.reason);
    }
    for failure in report.waveforms.failures() {
        eprintln!("flat waveform for {}: {}", failure.track, failure.reason);
    }
    for failure in &report.artwork.failures {
        eprintln!("no artwork for {}: {}", failure.track, failure.reason);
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
        assert!(!flat.no_artwork.0);

        let bare = run_arg::<StickArgs>(&["set-1", "--to", "/mnt/cdj", "--no-artwork"]).unwrap();
        assert!(bare.no_artwork.0);
    }

    #[test]
    fn force_is_a_flag_that_is_off_by_default() {
        let plain = run_arg::<StickArgs>(&["set-1", "--to", "/mnt/cdj"]).unwrap();
        assert!(!plain.force.0);
        let forced = run_arg::<StickArgs>(&["set-1", "--to", "/mnt/cdj", "--force"]).unwrap();
        assert!(forced.force.0);
        assert_eq!(
            parses(&[
                "cdj",
                "stick",
                "set",
                "--to",
                "/mnt/cdj",
                "--replace",
                "--force"
            ]),
            ["cdj", "stick"]
        );
    }

    #[test]
    fn the_help_explains_that_force_is_the_way_out_of_a_guess() {
        let text = help(&["cdj", "stick", "--help"]);
        for want in [
            "--force",
            "metadata alone",
            "a guess",
            "way out of it",
            "volume serial",
            "volume UUID",
        ] {
            assert!(text.contains(want), "{want}: {text}");
        }
    }

    fn volume(id: &str, label: Option<&str>) -> Volume {
        Volume {
            id: VolumeId::new(id).unwrap(),
            label: label.map(String::from),
        }
    }

    fn placed(path: &str) -> Placed {
        Placed {
            hash: ContentHash::new("abcd1234"),
            placement: Placement {
                path: path.into(),
                size: 12,
                written_at: 1_800_000_000,
                settings: "aiff-44100-16/v1/[]".into(),
            },
        }
    }

    #[test]
    fn a_placement_is_a_media_fact_per_volume_that_reads_back_for_that_volume_only() {
        let (stick, other) = (
            volume("0123-4567", Some("MDMA_TEST")),
            volume("89ab-cdef", None),
        );
        let (key, value) = placement_fact(&stick, &placed("Contents/a.aiff")).unwrap();
        assert_eq!(key.as_str(), "media.placed-0123-4567");
        assert_eq!(value.as_json()["volume_label"], "MDMA_TEST");
        let facts: ServiceFactList = vec![(key, value)];

        let got = remembered_on(&facts, &stick.id).unwrap();
        assert_eq!(got, placed("Contents/a.aiff").placement);
        // Another stick with the same label is another volume.
        assert_eq!(remembered_on(&facts, &other.id), None);
    }

    #[test]
    fn a_damaged_fact_is_nothing_remembered() {
        let stick = volume("0123-4567", None);
        let key = placement_key(&stick.id).unwrap();
        let damaged: ServiceFactList = vec![(
            key,
            OpaqueValue::new(serde_json::json!({"path": 3})).unwrap(),
        )];
        assert_eq!(remembered_on(&damaged, &stick.id), None);
        assert_eq!(remembered_on(&Vec::new(), &stick.id), None);
    }

    #[test]
    fn the_cover_is_fetched_from_the_route_the_console_picks() {
        let mut track = TrackInfo::new(ContentHash::new("abcd1234"));
        assert_eq!(cover_url("node.local", &track), None);

        track.cover_art_path = Some("cover-art/abcd1234.jpg".into());
        assert_eq!(
            cover_url("node.local", &track).as_deref(),
            Some("http://node.local/cover/abcd1234")
        );

        let cover: cover_store::CoverHash = format!("sha256:{}", "ab".repeat(32)).parse().unwrap();
        let want = format!("http://node.local/covers/{}", cover.hex());
        track.cover = Some(cover);
        assert_eq!(cover_url("node.local", &track), Some(want));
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
            "--no-artwork",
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
