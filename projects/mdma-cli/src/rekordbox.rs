use crate::args::{DryRun, OutputDir, PlaylistArg, SanitizedPlaylistName, StdinDash};
use crate::ctx::Ctx;
use crate::output::library_error;
use crate::rekordbox_exchange;
use crate::rekordbox_report::{self, who, Candidate, Problem};
use crate::rekordbox_stick::{self, ImportPath, ImportSource};
use crate::stdin::{require_stdin_hashes_or_usage, resolve_tracks_or_abort};
use crate::transfer::{
    build_http_client, download_tracks, existing_location_set, export_dest_path_checked,
    export_extension, path_cost, DownloadOutcome, ExportFormat, MAX_LOCATION_URI_BYTES,
};
use bpaf::{construct, Parser};
use client_facts::Facts;
use color_eyre::eyre::{bail, eyre};
use color_eyre::Result;
use hicli::Arg;
use library_ipc_client::{track_hashes, unresolved_entries};
use library_ipc_client::{Bpm, ContentHash, FactSource, Key, PlaylistEntry, TrackInfo};
use music_facts::{CueKind, MusicValue};
use playlist_import::{format_write_outcome, write_playlist, LibraryTrackLookup};
use rekordbox_roundtrip::Stars;
use rekordbox_xml::xml::TempoSet;
use rekordbox_xml::{parse_xml, RekordboxTrack};
use std::io::Write;
use track_matcher::{CandidateTrack, MatchResult};

/// MDMA playlist to export; repeat for several (or give `-` instead to read hashes from stdin)
#[derive(Debug, Clone, PartialEq, Eq, Arg)]
#[arg(long = "playlist", metavar = "PLAYLIST")]
pub(crate) struct ExportPlaylists(pub Vec<PlaylistArg>);

/// Where `rekordbox export` takes its tracks from: one or more playlists, or the
/// hashes on stdin. Exactly one of the two, decided at parse time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ExportSource {
    /// At least one playlist.
    Playlists(Vec<PlaylistArg>),
    /// `-`: hashes read from stdin.
    Stdin,
}

impl Arg for ExportSource {
    /// `--playlist PLAYLIST ...` or `-`.
    fn parser() -> impl Parser<Self> {
        let playlists = <ExportPlaylists as Arg>::parser().parse(|ExportPlaylists(playlists)| {
            if playlists.is_empty() {
                Err("expected --playlist PLAYLIST or `-` (read hashes from stdin)")
            } else {
                Ok(Self::Playlists(playlists))
            }
        });
        let stdin = <StdinDash as Arg>::parser().map(|_| Self::Stdin);
        construct!([playlists, stdin])
    }
}

/// Force a fresh XML and re-download everything (discards incremental sync). Also skips
/// grandfathering of existing paths: tracks whose paths exceed the rekordbox Location
/// budget get new, shortened paths (rekordbox will see them as new tracks and cues are lost).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Arg)]
#[arg(long = "replace")]
pub(crate) struct ReplaceXml(pub bool);

// Values of `rekordbox export`; playlist names are validated at parse time.
#[derive(Debug, Clone, PartialEq, Eq, Arg)]
pub(crate) struct RekordboxExportArgs {
    /// Directory to write to (created if it doesn't exist; default: ~/Music/mdma_rekordbox)
    pub(crate) output: OutputDir,
    pub(crate) format: Option<ExportFormat>,
    pub(crate) replace: ReplaceXml,
    pub(crate) source: ExportSource,
}

/// Create an MDMA playlist with the matched tracks. Invalid characters (spaces,
/// special chars) are replaced with `-`.
#[derive(Debug, Clone, PartialEq, Eq, Arg)]
#[arg(long = "playlist", metavar = "PLAYLIST")]
pub(crate) struct ImportPlaylist(pub Option<SanitizedPlaylistName>);

/// Import all playlists found in the XML as MDMA playlists
#[derive(Debug, Clone, Copy, PartialEq, Eq, Arg)]
#[arg(long = "all-playlists")]
pub(crate) struct AllPlaylists(pub bool);

/// Update BPM and Key facts from Rekordbox data for matched tracks
#[derive(Debug, Clone, Copy, PartialEq, Eq, Arg)]
#[arg(long = "enrich")]
pub(crate) struct Enrich(pub bool);

/// Write a TSV report of the tracks that did not match (unmatched and ambiguous, with
/// the reason and the candidates) and of the playlist entries dropped for them.
/// Also written with --dry-run.
#[derive(Debug, Clone, PartialEq, Eq, Arg)]
#[arg(long = "report", metavar = "FILE", complete = files)]
pub(crate) struct ReportFile(pub Option<std::path::PathBuf>);

// Values of `rekordbox import`; the path must be an XML file or a stick's root folder and
// the playlist name is sanitised, both at parse time. The path is a positional, so it comes
// last.
#[derive(Debug, Clone, PartialEq, Eq, Arg)]
pub(crate) struct RekordboxImportArgs {
    pub(crate) playlist: ImportPlaylist,
    pub(crate) all_playlists: AllPlaylists,
    pub(crate) enrich: Enrich,
    pub(crate) report: ReportFile,
    pub(crate) dry_run: DryRun,
    pub(crate) path: ImportPath,
}

/// The key of a rekordbox `Tonality`. rekordbox writes Camelot (`8A`) as well as
/// traditional notation (`Abm`, `C`, `F#m`, `Bb`); `Key`'s parser takes both.
fn parse_tonality(tonality: &str) -> Option<Key> {
    tonality.parse::<Key>().ok()
}

/// The `BitRate` (kbps) and `SampleRate` (Hz) the export XML states for a track.
///
/// They must describe the exported file: after an AIFF/WAV transcode the source's
/// facts (FLAC's compressed kbps, a 96 kHz rate that was downsampled) are wrong.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ExportedAudio {
    bitrate: Option<u32>,
    sample_rate: Option<u32>,
}

impl ExportedAudio {
    /// The values of the source file, right for an untouched (`Original`) export.
    fn of_source(track: &TrackInfo) -> Self {
        Self {
            bitrate: track.audio.bitrate.map(|b| b.value()),
            sample_rate: track.audio.sample_rate.map(|s| s.value()),
        }
    }

    /// Uncompressed PCM of the given format; the bit rate is computed the way
    /// rekordbox does (see [`audio_transcoder::pcm_bitrate_kbps`]).
    fn of_pcm(sample_rate: u32, bit_depth: u8, channels: u16) -> Self {
        Self {
            bitrate: Some(audio_transcoder::pcm_bitrate_kbps(
                sample_rate,
                bit_depth,
                channels,
            )),
            sample_rate: Some(sample_rate),
        }
    }

    /// Read the real format back from an exported AIFF/WAV file. When it cannot be
    /// read, the values are omitted: the source's would be wrong.
    fn of_exported_pcm_file(path: &std::path::Path) -> Self {
        match audio_metadata::extract_metadata(path) {
            Ok(audio_metadata::TrackMetadata {
                sample_rate: Some(rate),
                bit_depth: Some(depth),
                channels: Some(channels),
                ..
            }) => Self::of_pcm(rate, depth, channels),
            _ => {
                eprintln!(
                    "warning: cannot read the audio format of {}; BitRate and SampleRate are omitted from the XML",
                    path.display()
                );
                Self {
                    bitrate: None,
                    sample_rate: None,
                }
            }
        }
    }

    /// The values for a track exported under `format`: read back from the file
    /// when the destination is a PCM container (AIFF/WAV, whether transcoded or an
    /// already-PCM source served unchanged), the source's otherwise.
    fn of_export(format: &ExportFormat, path: &std::path::Path, track: &TrackInfo) -> Self {
        if format.static_extension().is_some() {
            Self::of_exported_pcm_file(path)
        } else {
            Self::of_source(track)
        }
    }
}

/// The tags every export of a track (rekordbox XML, CDJ stick) takes from its facts, decided
/// in one place so the exports agree.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct ExportTags {
    /// `Year`, else `RecordingYear`, as the fact has it.
    pub(crate) year: Option<String>,
    pub(crate) label: Option<String>,
    pub(crate) comment: Option<String>,
    /// `MainGenre`, else `FullGenre`, else what the node projects.
    pub(crate) genre: Option<String>,
}

impl ExportTags {
    /// The year as a number: the first four characters of the fact (`2019-05-02` is 2019).
    pub(crate) fn year_number(&self) -> Option<u16> {
        self.year.as_deref()?.trim().get(..4)?.parse().ok()
    }
}

/// Whether `text` is a JSON object or array.
fn is_json_structure(text: &str) -> bool {
    matches!(
        serde_json::from_str::<serde_json::Value>(text),
        Ok(serde_json::Value::Object(_) | serde_json::Value::Array(_))
    )
}

/// The tags of `track` for export, from its `facts` (display name and value pairs), falling
/// back to what the node projects for genre and label.
///
/// A value that parses as a JSON object or array is not a tag: it is a fact of a newer
/// build, listed as its compact JSON (ADR-053), and is passed over.
pub(crate) fn export_tags(track: &TrackInfo, facts: &[(String, String)]) -> ExportTags {
    let find_fact = |name: &str| -> Option<String> {
        facts
            .iter()
            .find(|(k, v)| k == name && !is_json_structure(v))
            .map(|(_, v)| v.clone())
    };
    ExportTags {
        year: find_fact("Year").or_else(|| find_fact("RecordingYear")),
        label: find_fact("Label").or_else(|| track.label.clone()),
        comment: find_fact("Comment"),
        genre: find_fact("MainGenre")
            .or_else(|| find_fact("FullGenre"))
            .or_else(|| track.genre.clone()),
    }
}

/// Build a single `RekordboxTrack` from MDMA metadata and file facts.
///
/// `dest_path` must be the already-canonicalised destination used for planning —
/// do not re-canonicalise here so the Location URI stays stable.
///
/// Cue points are sourced from `track.memory_cues` (the already-projected
/// structured data from the library), not from raw `get_facts` display strings.
/// This ensures retracted cues are never exported and no duplicate cues appear.
fn build_rekordbox_track(
    track: &TrackInfo,
    dest_path: &std::path::Path,
    ext: &str,
    size: u64,
    facts: &[(String, String)],
    audio: &ExportedAudio,
) -> rekordbox_xml::RefreshedTrack {
    let ExportedAudio {
        bitrate,
        sample_rate,
    } = *audio;
    let ExportTags {
        year,
        label,
        comment,
        genre,
    } = export_tags(track, facts);
    let genre = genre.unwrap_or_default();

    let date_added = track
        .added
        .as_deref()
        .and_then(|s| s.split('T').next())
        .map(String::from);

    let tonality = track.key.as_ref().map(rekordbox_xml::key_to_tonality);
    let average_bpm = track.bpm.map(|b| b.as_f32());
    let location = rekordbox_xml::path_to_file_uri(dest_path);

    // Convert the projected CueInfo structs → MusicValue::MemoryCue → PositionMark.
    // Using the projected data avoids the get_facts display-string path (B1 fix).
    let cues_as_music_values: Vec<MusicValue> = track
        .memory_cues
        .iter()
        .map(|c| MusicValue::MemoryCue {
            position_ms: c.position_ms,
            kind: c.kind.clone(),
            label: c.label.clone(),
            index: c.index,
        })
        .collect();
    let position_marks = rekordbox_roundtrip::position_marks_from_cues(&cues_as_music_values);

    // MDMA owns the grid: its stored grid is the TEMPO; without one, none is written.
    let tempo = track
        .beat_grid
        .as_ref()
        .map_or_else(TempoSet::default, |g| {
            TempoSet::single(rekordbox_roundtrip::tempo_from_grid(
                g.first_beat_ms,
                g.bpm,
                g.beats_per_bar,
            ))
        });

    rekordbox_xml::RefreshedTrack {
        name: track.title.clone().unwrap_or_else(|| "Unknown".to_string()),
        artist: track.artist.clone().unwrap_or_default(),
        album: track.album.clone().unwrap_or_default(),
        genre,
        kind: rekordbox_xml::ext_to_kind(ext).to_string(),
        size,
        total_time: track.duration.map(|d| d.value()).unwrap_or(0),
        average_bpm,
        tonality,
        track_number: track.track_number,
        disc_number: track.disc_number,
        year,
        label,
        comment,
        date_added,
        bitrate,
        sample_rate,
        location,
        tempo,
        rating: Stars::from_energy(track.energy).to_rating(),
        position_marks,
    }
}

/// The full hash of each available entry of a playlist, in order.
pub(crate) fn entry_hashes(entries: &[PlaylistEntry]) -> Vec<ContentHash> {
    track_hashes(entries)
        .into_iter()
        .map(ContentHash::from)
        .collect()
}

/// The name and the hashes of each playlist, in order. An entry that does not resolve is
/// warned about on stderr and left out, never silently.
pub(crate) fn resolve_playlist_hashes(
    library: &mdma_client::LibraryBackend,
    playlists: &[PlaylistArg],
) -> Result<Vec<(String, Vec<ContentHash>)>> {
    let mut result = Vec::with_capacity(playlists.len());
    for PlaylistArg(name) in playlists {
        let pname = name.as_str();
        let entries = library.playlist_entries(name).map_err(library_error)?;
        for unavailable in unresolved_entries(&entries) {
            eprintln!("warning: playlist '{}': {}", pname, unavailable);
        }
        result.push((pname.to_string(), entry_hashes(&entries)));
    }
    Ok(result)
}

/// The hashes of all the playlists, each once, in order of first occurrence.
pub(crate) fn union_hashes(per_playlist: &[(String, Vec<ContentHash>)]) -> Vec<ContentHash> {
    let mut seen: std::collections::HashSet<&ContentHash> = std::collections::HashSet::new();
    per_playlist
        .iter()
        .flat_map(|(_, hashes)| hashes)
        .filter(|hash| seen.insert(*hash))
        .cloned()
        .collect()
}

/// Locations to list in a playlist: the `hashes` that resolve to a location
/// which made it into `refreshed_locations`. Hashes of tracks that failed to
/// download are dropped.
///
/// Normalises case at the lookup boundary only; the URI written to
/// rekordbox.xml preserves its original case.
fn playlist_locations(
    hashes: &[ContentHash],
    hash_to_location: &std::collections::HashMap<String, String>,
    refreshed_locations: &std::collections::HashSet<String>,
) -> Vec<String> {
    hashes
        .iter()
        .filter_map(|h| {
            let loc = hash_to_location.get(h.as_str())?;
            if refreshed_locations.contains(&loc.to_lowercase()) {
                Some(loc.clone())
            } else {
                None
            }
        })
        .collect()
}

/// Export tracks to Rekordbox-compatible XML + audio files
///
/// Pass one or more --playlist flags to export named playlists, or `-` to read
/// hashes from stdin (stdin is read only for `-`). Exactly one of the two. The rating of
/// each track is written from its energy (energy 7 is 4 stars). Run
/// `mdma rekordbox import --enrich` before exporting: a rating changed in rekordbox
/// and not yet imported is overwritten by the export.
///
/// # Examples
///
/// ```sh
/// mdma rekordbox export --playlist my-set
/// mdma search --artist CBL | mdma rekordbox export -
/// ```
#[hicli::command]
pub(crate) fn export(args: RekordboxExportArgs, ctx: &Ctx) -> Result<()> {
    use std::collections::HashSet;

    let RekordboxExportArgs {
        output: OutputDir(output),
        format,
        replace: ReplaceXml(replace),
        source,
    } = args;
    // No playlists means the hashes come from stdin (`-`).
    let playlists = match source {
        ExportSource::Playlists(playlists) => playlists,
        ExportSource::Stdin => Vec::new(),
    };
    let library = ctx.node().library()?;
    let output = output.unwrap_or_else(|| {
        dirs::audio_dir()
            .map(|p| p.join("mdma_rekordbox"))
            .unwrap_or_else(|| std::path::PathBuf::from("./rekordbox-export/"))
    });

    let (node, node_ip) = ctx.node().require_node()?;

    // Collect hashes per playlist, or from stdin when no playlists given.
    //
    // hashes_per_playlist: ordered list of (playlist_name, ordered_hashes).
    // When stdin mode, one entry with empty name.
    let hashes_per_playlist: Vec<(String, Vec<ContentHash>)> = if !playlists.is_empty() {
        resolve_playlist_hashes(&library, &playlists)?
    } else {
        let hashes = require_stdin_hashes_or_usage(&[
            "Usage: mdma search --artist CBL | mdma rekordbox export -",
            "       mdma rekordbox export --playlist my-set",
        ])?;
        vec![("".to_string(), hashes)]
    };

    let all_hashes = union_hashes(&hashes_per_playlist);

    if all_hashes.is_empty() {
        bail!("All specified playlists are empty.");
    }

    // Resolve each unique hash to full TrackInfo
    let tracks = resolve_tracks_or_abort(&library, all_hashes)?;

    let http = build_http_client(&node, node_ip)?;

    // Create output directory early so we can canonicalise it for stable paths
    if let Err(e) = std::fs::create_dir_all(&output) {
        bail!("Failed to create output directory: {}", e);
    }
    let output_canon = output
        .canonicalize()
        .unwrap_or_else(|_| output.to_path_buf());

    // Resolve format: only --format (no lossless/lossy split for rekordbox export)
    let format_owned = format.unwrap_or(ExportFormat::Original);

    // Load existing XML for incremental sync (skip when --replace). Loaded
    // before planning destinations: its entries keep their paths even when
    // those exceed the Location budget (stable Locations preserve cues).
    let xml_path = output_canon.join("rekordbox.xml");
    let existing: Option<rekordbox_xml::RekordboxLibrary> = if !replace && xml_path.exists() {
        match std::fs::read_to_string(&xml_path) {
            Ok(bytes) => match rekordbox_xml::parse_xml(&bytes) {
                Ok(lib) => Some(lib),
                Err(err) => {
                    bail!(
                        "failed to parse existing rekordbox.xml: {}. Inspect the file or re-run with --replace to regenerate.",
                        err
                    );
                }
            },
            Err(e) => {
                eprintln!("Warning: could not read existing rekordbox.xml ({}); treating as fresh export.", e);
                None
            }
        }
    } else {
        None
    };
    let existing_locations = existing_location_set(existing.as_ref());

    // Build (TrackInfo, canonical_dest_path, ext) for every unique desired track.
    // dest_path is canonicalised so the Location URI is stable pre- and post-download.
    let mut too_long_count = 0usize;
    let desired: Vec<(TrackInfo, std::path::PathBuf, String)> = tracks
        .into_iter()
        .map(|track| {
            let ext = export_extension(&format_owned, &track);
            let (raw_dest, fits) =
                export_dest_path_checked(&output_canon, &track, &ext, &existing_locations);
            too_long_count += usize::from(!fits);
            // Canonicalise if the file already exists; fall back to the absolute path otherwise.
            let dest = raw_dest.canonicalize().unwrap_or_else(|_| raw_dest.clone());
            (track, dest, ext)
        })
        .collect();

    if too_long_count > 0 {
        eprintln!(
            "warning: {} new track path(s) still exceed {} bytes as an encoded rekordbox \
             Location even with artist/album/title shortened to the minimum; the output \
             directory {} ({} bytes) leaves too little room. rekordbox on macOS may reject \
             them. Use a shorter output directory (e.g. ~/mdma-export).",
            too_long_count,
            MAX_LOCATION_URI_BYTES,
            output_canon.display(),
            path_cost(&output_canon.to_string_lossy())
        );
    }

    // hash → canonical dest location URI, for playlist location building.
    // Insert all three hash forms (full, 12-char short, 8-char short) so that
    // playlists stored in any format on disk resolve correctly.
    let hash_location_pairs: Vec<rekordbox_roundtrip::HashLocation> = desired
        .iter()
        .map(|(track, dest, _)| rekordbox_roundtrip::HashLocation {
            hash: track.content_hash.clone(),
            location: rekordbox_xml::path_to_file_uri(dest),
        })
        .collect();
    let hash_to_location = rekordbox_roundtrip::build_hash_to_location(&hash_location_pairs);

    // Build DesiredTrack list for the planner
    let desired_for_plan: Vec<rekordbox_xml::DesiredTrack> = desired
        .iter()
        .map(|(track, dest, _ext)| rekordbox_xml::DesiredTrack {
            dest_path: dest.clone(),
            source_id: track.content_hash.as_str().to_string(),
        })
        .collect();

    let plan = rekordbox_xml::plan_export(existing.as_ref(), &desired_for_plan, |p| p.exists());

    // Warn about planning anomalies
    for collision in &plan.collisions {
        eprintln!(
            "warning: destination path {} is shared by {} tracks ({}); each later track \
             overwrites the previous one, so only the last will remain on disk",
            collision.dest_path.display(),
            collision.source_ids.len(),
            collision.source_ids.join(", ")
        );
    }
    for fc in &plan.format_changes {
        let old_ext = std::path::Path::new(&fc.existing_location)
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("?");
        let new_ext = fc
            .new_dest_path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("?");
        eprintln!(
            "warning: {} already exported as .{}; new --format produces .{} — treating as a new track. Use --replace to reset the XML.",
            fc.existing_location, old_ext, new_ext
        );
    }

    // Filter download list to only tracks not already on disk
    let to_download_set: HashSet<std::path::PathBuf> = plan
        .to_download
        .iter()
        .map(|p| p.dest_path.clone())
        .collect();

    let download_tracks_only: Vec<TrackInfo> = desired
        .iter()
        .filter(|(_, dest, _)| to_download_set.contains(dest))
        .map(|(track, _, _)| track.clone())
        .collect();

    let new_count = plan.to_download.len();
    let unchanged_count = plan.to_skip.len();

    // Download to exactly the planned destinations (which may be grandfathered
    // paths longer than the budget), not a re-derived budgeted path.
    let planned_dest: std::collections::HashMap<&str, &std::path::PathBuf> = desired
        .iter()
        .map(|(track, dest, _)| (track.content_hash.as_str(), dest))
        .collect();
    let results = download_tracks(
        &node,
        &download_tracks_only,
        &http,
        |_track| format_owned,
        |track, _ext| planned_dest[track.content_hash.as_str()].clone(),
    );

    let fail_count = results
        .iter()
        .filter(|r| matches!(r.outcome, DownloadOutcome::Failure { .. }))
        .count();

    // Build a map of downloaded track hash → (dest, ext, size) for the refreshed set
    let mut downloaded_map: std::collections::HashMap<String, (std::path::PathBuf, String, u64)> =
        std::collections::HashMap::new();
    for attempt in &results {
        if let DownloadOutcome::Success { dest, ext, size } = &attempt.outcome {
            downloaded_map.insert(
                attempt.track.content_hash.as_str().to_string(),
                (dest.clone(), ext.clone(), *size),
            );
        }
    }

    // Build the skipped-location set for quick membership checks.
    // Keys are lowercased so that case-mismatches between the existing-XML
    // round-trip path and the freshly-built URI path do not miss on-disk tracks.
    let skipped_locations: HashSet<String> =
        plan.to_skip.into_iter().map(|s| s.to_lowercase()).collect();

    // Only include tracks that are either freshly downloaded or already on disk.
    // Failed downloads are logged and dropped — a partial XML is worse than the
    // last-good XML, so we abort before writing if any download failed.
    let mut refreshed: Vec<rekordbox_xml::RefreshedTrack> = Vec::with_capacity(desired.len());
    // What this export writes as the rating of each track: the base of the next import.
    let mut exported: Vec<(ContentHash, Stars)> = Vec::with_capacity(desired.len());
    for (track, dest, ext) in &desired {
        let hash_str = track.content_hash.as_str().to_string();
        let location = rekordbox_xml::path_to_file_uri(dest);

        let resolved = if let Some((dl_dest, dl_ext, dl_size)) = downloaded_map.get(&hash_str) {
            // Freshly downloaded.
            Some((dl_dest.clone(), dl_ext.clone(), *dl_size))
        } else if skipped_locations.contains(&location.to_lowercase()) {
            // Already on disk — get size from filesystem.
            let size = std::fs::metadata(dest).map(|m| m.len()).unwrap_or(0);
            Some((dest.clone(), ext.clone(), size))
        } else {
            // Download failed — skip this track.
            None
        };

        if let Some((actual_dest, actual_ext, size)) = resolved {
            let facts: Vec<(String, String)> = library
                .get_facts(&track.content_hash)
                .map(|(_hash, facts)| facts)
                .unwrap_or_default();
            exported.push((track.content_hash.clone(), Stars::from_energy(track.energy)));
            let audio = ExportedAudio::of_export(&format_owned, &actual_dest, track);
            refreshed.push(build_rekordbox_track(
                track,
                &actual_dest,
                &actual_ext,
                size,
                &facts,
                &audio,
            ));
        }
    }

    // Abort before touching the XML if any download failed; leave the last-good
    // XML in place so the user can re-run after fixing the problem.
    if fail_count > 0 {
        bail!(
            "{} download(s) failed — XML not written. Re-run to retry.",
            fail_count
        );
    }

    if refreshed.is_empty() {
        bail!("No tracks available. Aborting XML generation.");
    }

    // Build a set of locations that actually made it into refreshed.
    // Keys are lowercased so that case-mismatches between the existing-XML
    // round-trip path and the freshly-built URI path do not drop tracks.
    let refreshed_locations: HashSet<String> = refreshed
        .iter()
        .map(|r| r.location.to_lowercase())
        .collect();

    // Build PlaylistUpdate per playlist. Each playlist references its own full track list
    // (not the deduplicated union), so overlapping tracks appear in both playlists.
    // Unresolved hashes (failed downloads) are dropped.
    let playlist_updates: Vec<rekordbox_xml::PlaylistUpdate> = hashes_per_playlist
        .iter()
        .map(|(pname, hs)| rekordbox_xml::PlaylistUpdate {
            name: pname.clone(),
            locations: playlist_locations(hs, &hash_to_location, &refreshed_locations),
        })
        .collect();

    let merged = rekordbox_xml::merge_export(existing, refreshed, &playlist_updates);

    let total_tracks = merged.tracks.len();
    let total_playlists = merged.playlists.len();

    let xml = merged.to_xml();
    std::fs::write(&xml_path, xml.as_bytes())
        .map_err(|e| eyre!("Failed to write rekordbox.xml: {}", e))?;

    // The ratings just written are what was last exchanged (ADR-034).
    rekordbox_exchange::record_export(
        &rekordbox_exchange::state_file(&ctx.node().env().locations)?,
        &rekordbox_exchange::node_key(ctx.node())?,
        &exported,
    )
    .map_err(|e| eyre!("rekordbox.xml is written, but the exchange state is not: {e:#}"))?;

    eprintln!();
    let mode_prefix = if replace { "Replace" } else { "Sync" };
    let total_desired = desired.len();

    if playlists.is_empty() {
        // stdin mode
        eprintln!(
            "{}: {} tracks ({} new, {} already on disk).",
            mode_prefix, total_desired, new_count, unchanged_count
        );
    } else if playlists.len() == 1 {
        eprintln!(
            "{}: {} tracks in playlist '{}' ({} new, {} already on disk).",
            mode_prefix,
            total_desired,
            playlists[0].0.as_str(),
            new_count,
            unchanged_count
        );
    } else {
        // Multi-playlist summary: show per-playlist track counts.
        let per_playlist: Vec<String> = hashes_per_playlist
            .iter()
            .map(|(name, hs)| format!("{}: {}", name, hs.len()))
            .collect();
        eprintln!(
            "{}: {} tracks across {} playlists ({}) ({} new, {} already on disk).",
            mode_prefix,
            total_desired,
            playlists.len(),
            per_playlist.join(", "),
            new_count,
            unchanged_count
        );
    }

    eprintln!(
        "Library now: {} tracks across {} playlists.",
        total_tracks, total_playlists
    );
    eprintln!("XML written to: {}", xml_path.display());

    Ok(())
}

/// What enrich does about the beat grid at one matched rekordbox track.
#[derive(Debug, PartialEq)]
enum GridAction {
    /// Nothing: no TEMPO (`GridChoice::Keep`), or the library track was already
    /// decided at an earlier copy. Counted in no tally.
    Nothing,
    /// The library already has rekordbox's grid: nothing is written.
    Unchanged,
    /// Assert this grid; `case` says why it replaces the library's grid, for the
    /// report. `retract` is the grid it supersedes (if any), retracted first so the
    /// old one cannot resurface when the new one is later retracted. A retract only
    /// cancels a grid from the same source, so grids of other sources stay.
    Write {
        grid: MusicValue,
        case: GridCase,
        retract: Option<MusicValue>,
    },
    /// MDMA's grid was edited in MDMA after the last import and rekordbox's is what
    /// that import wrote: MDMA's stays, to be exported to rekordbox. Counted as kept
    /// MDMA edit, not as a conflict. `rekordbox` is the grid the XML has.
    KeepMdma { rekordbox: MusicValue },
    /// The copies disagree: no grid is written.
    Conflict { copies: usize },
    /// Variable tempo: no grid is written, and the library's grid is the first
    /// anchor alone, a truncation, so it is retracted.
    RetractTruncation(MusicValue),
}

/// Why the import replaces, or keeps, a library grid that differs from rekordbox's.
/// Rekordbox is the source of truth for grids (ADR-005, amended 2026-12-08); the base
/// of the three-way decision is the grid the last rekordbox import wrote.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GridCase {
    /// The library had no grid.
    New,
    /// MDMA's grid is the one the last import wrote; rekordbox's differs: it was
    /// edited in rekordbox.
    EditedInRekordbox,
    /// No import is on record that the import can see (the library does not yet
    /// expose it, and the old August imports were tagged User): MDMA's is treated as
    /// unedited, so rekordbox wins.
    NoEarlierImport,
    /// MDMA's grid and rekordbox's both differ from the last import's: a conflict.
    /// Rekordbox's is taken; MDMA's old value stays in the fact log.
    EditedInBoth,
    /// MDMA's grid was edited in MDMA; rekordbox's is what the last import wrote.
    EditedInMdma,
}

/// What the three-way rule decides for one library track.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GridDecision {
    /// The library already has rekordbox's grid.
    Current,
    /// Replace the library's grid with rekordbox's.
    Take(GridCase),
    /// Keep MDMA's grid ([`GridCase::EditedInMdma`]).
    KeepMdma,
}

/// How finely one input states times and tempos (ADR-057 decision 8). The one rule
/// of every comparison in [`apply_import`]: the incoming value is compared with the
/// current fact rounded to the incoming precision; equal means current, and nothing
/// is written. Nothing here is specific to a source: each input declares its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Precision {
    /// The step of a time (a beat, a cue position, a loop length), in ms.
    time_step_ms: u32,
    /// The step of a tempo, in hundredths of a BPM.
    bpm_step_hundredths: u32,
}

impl Precision {
    /// A rekordbox USB stick: whole ms, hundredths of a BPM (ANLZ holds nothing finer).
    pub(crate) const STICK: Self = Self::new(1, 1);

    /// A rekordbox XML export: `Inizio` and `Start` with 3 decimals of seconds (1 ms),
    /// `Bpm` with 2 decimals (hundredths). These are the decimals this repository's
    /// writer and parser fixtures use, which follow rekordbox's own XML; no real
    /// rekordbox export is checked in to measure them on (ADR-057 names the
    /// `CDJ_RB_HW1` pair for that). If measuring shows fewer decimals, only this
    /// constant changes.
    pub(crate) const XML: Self = Self::new(1, 1);

    const fn new(time_step_ms: u32, bpm_step_hundredths: u32) -> Self {
        assert!(time_step_ms > 0 && bpm_step_hundredths > 0);
        Self {
            time_step_ms,
            bpm_step_hundredths,
        }
    }

    /// `value` at the nearest multiple of `step` (halves round up).
    fn round(value: u32, step: u32) -> u32 {
        let step = u64::from(step);
        let rounded = (u64::from(value) + step / 2) / step * step;
        u32::try_from(rounded).unwrap_or(u32::MAX)
    }

    /// Is the `current` time the `incoming` one, at this precision?
    fn same_ms(self, incoming: u32, current: u32) -> bool {
        incoming == Self::round(current, self.time_step_ms)
    }

    /// Is the `current` tempo the `incoming` one, at this precision?
    fn same_bpm(self, incoming: Bpm, current: Bpm) -> bool {
        incoming.as_hundredths() == Self::round(current.as_hundredths(), self.bpm_step_hundredths)
    }

    /// Is the `current` cue kind the `incoming` one (a loop by its length), at this
    /// precision?
    fn same_cue_kind(self, incoming: &CueKind, current: &CueKind) -> bool {
        match (incoming, current) {
            (CueKind::Loop { length_ms: new }, CueKind::Loop { length_ms: old }) => {
                self.same_ms(*new, *old)
            }
            (CueKind::Memory, CueKind::Memory) | (CueKind::Hot, CueKind::Hot) => true,
            _ => false,
        }
    }
}

/// What the input stage tells the apply stage about its input: the source its facts
/// are written as (ADR-057 decision 3) and how precisely it states them (decision 8).
#[derive(Debug, Clone)]
pub(crate) struct ImportInput {
    source: FactSource,
    precision: Precision,
}

impl ImportInput {
    /// A rekordbox XML export, written as `rekordbox_source`.
    pub(crate) fn xml() -> Self {
        Self {
            source: library_ipc_client::rekordbox_source(env!("CARGO_PKG_VERSION")),
            precision: Precision::XML,
        }
    }

    /// A rekordbox USB stick, written as `rekordbox_usb_source`.
    pub(crate) fn stick() -> Self {
        Self {
            source: library_ipc_client::rekordbox_usb_source(env!("CARGO_PKG_VERSION")),
            precision: Precision::STICK,
        }
    }
}

fn same_grid(
    info: &library_ipc_client::BeatGridInfo,
    grid: &MusicValue,
    precision: Precision,
) -> bool {
    matches!(
        grid,
        MusicValue::BeatGrid { first_beat_ms, bpm, beats_per_bar }
            if precision.same_ms(*first_beat_ms, info.first_beat_ms)
                && precision.same_bpm(*bpm, info.bpm)
                && info.beats_per_bar == *beats_per_bar
    )
}

/// The three-way rule: `base` is the grid the last rekordbox import wrote (the latest
/// grid fact with the rekordbox origin), `mdma` the library's grid now, `rekordbox`
/// the grid of the input, compared at its `precision`. With no `base`, MDMA's grid
/// counts as unedited.
fn decide_grid(
    base: Option<&library_ipc_client::BeatGridInfo>,
    mdma: Option<&library_ipc_client::BeatGridInfo>,
    rekordbox: &MusicValue,
    precision: Precision,
) -> GridDecision {
    let Some(mdma) = mdma else {
        return GridDecision::Take(GridCase::New);
    };
    if same_grid(mdma, rekordbox, precision) {
        return GridDecision::Current;
    }
    let Some(base) = base else {
        return GridDecision::Take(GridCase::NoEarlierImport);
    };
    if mdma == base {
        GridDecision::Take(GridCase::EditedInRekordbox)
    } else if same_grid(base, rekordbox, precision) {
        GridDecision::KeepMdma
    } else {
        GridDecision::Take(GridCase::EditedInBoth)
    }
}

/// The grid the last rekordbox import wrote for this track: the base of the
/// three-way rule ([`decide_grid`]). The library does not yet tell the import which
/// source asserted a grid fact (`GetFacts` and `TrackInfo` carry no provenance), so
/// no base can be known and MDMA's grid always counts as unedited: rekordbox wins.
/// When the library exposes the latest grid fact with the rekordbox origin (issue
/// #203, "Library: expose the last rekordbox-imported beat grid per track"), it
/// belongs here.
fn last_import_grid(_hash: &ContentHash) -> Option<library_ipc_client::BeatGridInfo> {
    None
}

/// `first beat 156 ms, 128.00 bpm, 4/bar`.
fn describe_grid(first_beat_ms: u32, bpm: Bpm, beats_per_bar: u8) -> String {
    format!(
        "first beat {first_beat_ms} ms, {:.2} bpm, {beats_per_bar}/bar",
        bpm.as_f32()
    )
}

fn describe_value(grid: &MusicValue) -> String {
    match grid {
        MusicValue::BeatGrid {
            first_beat_ms,
            bpm,
            beats_per_bar,
        } => describe_grid(*first_beat_ms, *bpm, *beats_per_bar),
        other => format!("{other:?}"),
    }
}

fn describe_info(info: &library_ipc_client::BeatGridInfo) -> String {
    describe_grid(info.first_beat_ms, info.bpm, info.beats_per_bar)
}

/// The line the import report gives for a grid it changes (or, with an MDMA edit,
/// keeps): `Artist - Title: old -> new (why)`.
fn describe_grid_change(
    who: &str,
    case: GridCase,
    mdma: Option<&library_ipc_client::BeatGridInfo>,
    rekordbox: &MusicValue,
) -> String {
    let old = mdma.map_or_else(|| "no grid".to_string(), describe_info);
    let new = describe_value(rekordbox);
    match case {
        GridCase::New => format!("{who}: {old} \u{2192} {new} (no grid in MDMA)"),
        GridCase::EditedInRekordbox => {
            format!("{who}: {old} \u{2192} {new} (edited in rekordbox)")
        }
        GridCase::NoEarlierImport => {
            format!("{who}: {old} \u{2192} {new} (rekordbox is the source of truth)")
        }
        GridCase::EditedInBoth => format!(
            "conflict: {who}: edited in both since the last import; rekordbox has {new}, \
             MDMA has {old}; rekordbox's is taken, MDMA's edit is replaced (it stays in the \
             fact log)"
        ),
        GridCase::EditedInMdma => format!(
            "{who}: edited in MDMA after the last import; will be exported to rekordbox \
             (MDMA has {old}, rekordbox has {new})"
        ),
    }
}

fn grid_value_of(info: &library_ipc_client::BeatGridInfo) -> MusicValue {
    MusicValue::BeatGrid {
        first_beat_ms: info.first_beat_ms,
        bpm: info.bpm,
        beats_per_bar: info.beats_per_bar,
    }
}

/// The grid decision for one library track, taken the first time one of its
/// rekordbox copies is visited (`decided` remembers which have been), so the grid is
/// written, retracted or reported once however many copies there are. `base` is the
/// grid the last rekordbox import wrote, when known (see [`decide_grid`]).
fn plan_grid_action<'a>(
    decided: &mut std::collections::HashSet<&'a ContentHash>,
    hash: &'a ContentHash,
    choice: &rekordbox_report::GridChoice<'_>,
    base: Option<&library_ipc_client::BeatGridInfo>,
    current: Option<&library_ipc_client::BeatGridInfo>,
    precision: Precision,
) -> GridAction {
    use rekordbox_report::GridChoice;
    if !decided.insert(hash) {
        return GridAction::Nothing;
    }
    match choice {
        GridChoice::Keep => GridAction::Nothing,
        GridChoice::Write(grid) => match decide_grid(base, current, grid, precision) {
            GridDecision::Current => GridAction::Unchanged,
            GridDecision::Take(case) => GridAction::Write {
                grid: grid.clone(),
                case,
                retract: current.map(grid_value_of),
            },
            GridDecision::KeepMdma => GridAction::KeepMdma {
                rekordbox: grid.clone(),
            },
        },
        GridChoice::Conflict(copies) => GridAction::Conflict {
            copies: copies.len(),
        },
        GridChoice::Variable(copies) => copies
            .iter()
            .filter_map(|c| c.first_anchor_grid.as_ref())
            .find(|g| current.is_some_and(|c| same_grid(c, g, precision)))
            // A retract names the stored value, which may be finer than the input's.
            .and(current)
            .map_or(GridAction::Nothing, |c| {
                GridAction::RetractTruncation(grid_value_of(c))
            }),
    }
}

/// What `--enrich` did, or with `--dry-run` would do, for one kind of fact. Every fact
/// the import acts on lands in exactly one of the five. A track with no such fact (no
/// TEMPO, no BPM, a BPM of 0) is in none: there is nothing to count.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Tally {
    /// Written (retracted, for a grid that was only the first anchor).
    pub(crate) applied: usize,
    /// Already what the library shows, or already written for another copy of the track:
    /// nothing written.
    pub(crate) unchanged: usize,
    /// The rekordbox copies disagree: the library is left as it is.
    pub(crate) kept_local: usize,
    /// A grid edited in MDMA after the last import: MDMA's stays, to be exported.
    pub(crate) kept_mdma_edit: usize,
    /// A value that does not parse (a BPM or Tonality), or that the library would not
    /// read or accept: nothing was done.
    pub(crate) failed: usize,
}

/// What the playlist writes of an import did, or with `--dry-run` would do.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PlaylistTally {
    /// Playlists written, new and replaced.
    pub(crate) written: usize,
    /// Of those, the ones that replaced an existing playlist.
    pub(crate) replaced: usize,
    /// Playlists not written: nothing matched, or a name that cannot be used.
    pub(crate) skipped: usize,
    pub(crate) failed: usize,
}

impl PlaylistTally {
    pub(crate) fn summary(&self, dry_run: bool) -> String {
        if dry_run {
            format!(
                "Playlists (dry run): would write {}, skipped {}",
                self.written, self.skipped
            )
        } else {
            format!(
                "Playlists: written {} (replaced {}), skipped {}, failed {}",
                self.written, self.replaced, self.skipped, self.failed
            )
        }
    }
}

impl Tally {
    fn describe(&self, label: &str, dry_run: bool) -> String {
        let apply = if dry_run { "would apply" } else { "applied" };
        format!(
            "  {label:<12} {apply} {}, unchanged {}, kept local {} (conflict), kept MDMA edit {}, \
             failed {}",
            self.applied, self.unchanged, self.kept_local, self.kept_mdma_edit, self.failed
        )
    }
}

/// The tallies of an `--enrich`, per kind of fact. Energy has its own report
/// ([`rekordbox_exchange::EnergyReport`]); playlists have [`PlaylistTally`].
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct EnrichReport {
    pub(crate) bpm: Tally,
    pub(crate) key: Tally,
    pub(crate) beat_grid: Tally,
    pub(crate) memory_cues: Tally,
    /// One entry per grid the import changed or kept: old to new first beat and bpm,
    /// with why ([`describe_grid_change`]).
    pub(crate) grid_changes: Vec<GridChange>,
}

/// A line of the import report about one grid, and the case that applied.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct GridChange {
    case: GridCase,
    line: String,
}

impl GridChange {
    /// Edited in both MDMA and rekordbox since the last import.
    pub(crate) fn is_conflict(&self) -> bool {
        self.case == GridCase::EditedInBoth
    }

    pub(crate) fn line(&self) -> &str {
        &self.line
    }
}

impl EnrichReport {
    /// The facts written: what the library receives, which is what the user sees change.
    pub(crate) fn applied(&self) -> usize {
        self.bpm.applied + self.key.applied + self.beat_grid.applied + self.memory_cues.applied
    }

    pub(crate) fn summary(&self, dry_run: bool) -> String {
        let head = if dry_run {
            format!(
                "Enrich (dry run, nothing written; {} fact(s) would be written):",
                self.applied()
            )
        } else {
            format!("Enrich ({} fact(s) written):", self.applied())
        };
        let mut lines = vec![
            head,
            self.bpm.describe("BPM", dry_run),
            self.key.describe("Key", dry_run),
            self.beat_grid.describe("Beat grid", dry_run),
        ];
        lines.extend(
            self.grid_changes
                .iter()
                .map(|change| format!("    grid: {}", change.line())),
        );
        lines.push(self.memory_cues.describe("Memory cues", dry_run));
        lines.join("\n")
    }
}

/// Writes the facts of matched rekordbox tracks to the library, and counts each one in
/// the [`EnrichReport`] as written, unchanged, kept local or failed.
struct Enricher<'a> {
    library: &'a mdma_client::LibraryBackend,
    /// The source the facts are written as, and the precision they are compared at:
    /// both chosen by the input stage.
    input: ImportInput,
    dry_run: bool,
    /// Dry run only: the facts (library track, what) already counted as written.
    planned: std::cell::RefCell<std::collections::HashSet<(ContentHash, String)>>,
    /// Where the `[dry-run]` lines go, and where the warnings and failures go.
    out: std::cell::RefCell<&'a mut dyn Write>,
    err: std::cell::RefCell<&'a mut dyn Write>,
}

impl<'a> Enricher<'a> {
    fn new(
        library: &'a mdma_client::LibraryBackend,
        input: ImportInput,
        dry_run: bool,
        out: &'a mut dyn Write,
        err: &'a mut dyn Write,
    ) -> Self {
        Self {
            library,
            input,
            dry_run,
            planned: Default::default(),
            out: out.into(),
            err: err.into(),
        }
    }
}

impl Enricher<'_> {
    /// A line for `out`. These lines are diagnostics: a writer that has failed fails the
    /// summary written to it next.
    fn say(&self, line: std::fmt::Arguments<'_>) {
        let _ = writeln!(self.out.borrow_mut(), "{line}");
    }

    /// A line for `err`.
    fn warn(&self, line: std::fmt::Arguments<'_>) {
        let _ = writeln!(self.err.borrow_mut(), "{line}");
    }

    /// Write `fact` unless this is a dry run; either way count it as applied (or failed).
    fn write(
        &self,
        tally: &mut Tally,
        hash: &ContentHash,
        kind: &str,
        what: &str,
        who: &str,
        fact: MusicValue,
    ) {
        if self.dry_run {
            // Nothing is written, so a second copy would still find the library as it was:
            // a fact already planned is what the real run's second copy sees as unchanged.
            if self
                .planned
                .borrow_mut()
                .insert((hash.clone(), what.to_string()))
            {
                self.say(format_args!("[dry-run] Would write {what} for {who}"));
                tally.applied += 1;
            } else {
                tally.unchanged += 1;
            }
            return;
        }
        match self.library.write_fact_as(hash, fact, &self.input.source) {
            Ok(()) => tally.applied += 1,
            Err(e) => {
                self.warn(format_args!("Failed to write {kind} for {who}: {e}"));
                tally.failed += 1;
            }
        }
    }

    /// The facts (and, with `energy`, the rating) of every matched rekordbox track.
    fn matched(
        &self,
        matched: &[(&RekordboxTrack, ContentHash)],
        grid_choices: &std::collections::HashMap<&ContentHash, rekordbox_report::GridChoice<'_>>,
        mut energy: Option<&mut rekordbox_exchange::EnergySync>,
    ) -> EnrichReport {
        let mut report = EnrichReport::default();
        let mut grid_decided: std::collections::HashSet<&ContentHash> =
            std::collections::HashSet::new();
        for (rb_track, hash) in matched {
            // The current facts; when they cannot be fetched everything is written.
            let fetched = self.library.get_track(hash);
            let existing = fetched.as_ref().ok();

            // The BeatGrid is decided once per library track, from the choice over all
            // its rekordbox copies (see `plan_grid_action`).
            let grid_action = plan_grid_action(
                &mut grid_decided,
                hash,
                &grid_choices[hash],
                last_import_grid(hash).as_ref(),
                existing.and_then(|t| t.beat_grid.as_ref()),
                self.input.precision,
            );
            self.track(rb_track, hash, existing, grid_action, &mut report);

            if let Some(energy) = energy.as_deref_mut() {
                let mut err = self.err.borrow_mut();
                energy.track(
                    self.library,
                    &self.input.source,
                    rb_track,
                    hash,
                    fetched.as_ref(),
                    &mut **err,
                );
            }
        }
        report
    }

    /// The facts of one matched rekordbox track. `existing` is the library track as it is
    /// now (none when it could not be fetched: everything is then written).
    fn track(
        &self,
        rb_track: &RekordboxTrack,
        hash: &ContentHash,
        existing: Option<&TrackInfo>,
        grid_action: GridAction,
        report: &mut EnrichReport,
    ) {
        let who = who(rb_track);

        // rekordbox writes AverageBpm="0.00" for a track it has not analysed: no BPM.
        if let Some(bpm_f32) = rb_track.average_bpm.filter(|b| *b != 0.0) {
            match Bpm::from_f32(bpm_f32) {
                Err(e) => {
                    self.warn(format_args!(
                        "warning: unusable AverageBpm {bpm_f32} for {who} ({e}); no BPM written"
                    ));
                    report.bpm.failed += 1;
                }
                Ok(bpm)
                    if existing
                        .and_then(|t| t.bpm)
                        .is_some_and(|current| self.input.precision.same_bpm(bpm, current)) =>
                {
                    report.bpm.unchanged += 1
                }
                Ok(bpm) => {
                    let what = format!("BPM {bpm_f32}");
                    self.write(
                        &mut report.bpm,
                        hash,
                        "BPM",
                        &what,
                        &who,
                        MusicValue::Bpm(bpm),
                    );
                }
            }
        }

        if let Some(tonality) = rb_track
            .tonality
            .as_deref()
            .map(str::trim)
            .filter(|t| !t.is_empty())
        {
            match parse_tonality(tonality) {
                None => {
                    self.warn(format_args!(
                        "warning: unrecognised Tonality '{tonality}' for {who}; no Key written"
                    ));
                    report.key.failed += 1;
                }
                Some(key) if existing.and_then(|t| t.key) == Some(key) => report.key.unchanged += 1,
                Some(key) => {
                    let what = format!("Key {tonality}");
                    self.write(
                        &mut report.key,
                        hash,
                        "Key",
                        &what,
                        &who,
                        MusicValue::Key(key),
                    );
                }
            }
        }

        self.beat_grid(
            hash,
            &who,
            existing,
            grid_action,
            &mut report.beat_grid,
            &mut report.grid_changes,
        );

        // Guard: a cue that already exists in the projection is not written. An incoming
        // cue without a label matches whatever label the existing cue has (USB sticks
        // carry no cue names).
        let precision = self.input.precision;
        let cues = rekordbox_roundtrip::cues_from_position_marks(&rb_track.position_marks);
        for cue in cues {
            let already_current = match (&cue, existing) {
                (
                    MusicValue::MemoryCue {
                        position_ms,
                        kind,
                        label,
                        index,
                    },
                    Some(t),
                ) => t.memory_cues.iter().any(|c| {
                    precision.same_ms(*position_ms, c.position_ms)
                        && precision.same_cue_kind(kind, &c.kind)
                        && (label.is_none() || c.label == *label)
                        && c.index == *index
                }),
                _ => false,
            };
            if already_current {
                report.memory_cues.unchanged += 1;
            } else {
                let what = cue.to_string();
                self.write(&mut report.memory_cues, hash, "MemoryCue", &what, &who, cue);
            }
        }
    }

    fn beat_grid(
        &self,
        hash: &ContentHash,
        who: &str,
        existing: Option<&TrackInfo>,
        grid_action: GridAction,
        tally: &mut Tally,
        changes: &mut Vec<GridChange>,
    ) {
        let current = existing.and_then(|t| t.beat_grid.as_ref());
        match grid_action {
            GridAction::Nothing => {}
            GridAction::Conflict { copies } => {
                tally.kept_local += 1;
                if self.dry_run {
                    self.say(format_args!(
                        "[dry-run] Would write no BeatGrid for {who}: {copies} rekordbox tracks \
                         have different grids"
                    ));
                }
            }
            // The dry run cannot know whether the retract finds the fact (it may be another
            // source's grid): it counts "would apply", where the real run may find
            // "unchanged" when there was nothing to retract.
            GridAction::RetractTruncation(old) if self.dry_run => {
                self.say(format_args!(
                    "[dry-run] Would retract {old:?} for {who}: variable tempo, the grid is \
                     only the first anchor"
                ));
                tally.applied += 1;
            }
            GridAction::RetractTruncation(old) => {
                match self.library.retract_fact_as(hash, old, &self.input.source) {
                    Ok(true) => tally.applied += 1,
                    // Nothing to retract: the grid came from another source.
                    Ok(false) => tally.unchanged += 1,
                    Err(e) => {
                        self.warn(format_args!("Failed to retract BeatGrid for {who}: {e}"));
                        tally.failed += 1;
                    }
                }
            }
            GridAction::Unchanged => tally.unchanged += 1,
            GridAction::KeepMdma { rekordbox } => {
                tally.kept_mdma_edit += 1;
                let change = GridChange {
                    case: GridCase::EditedInMdma,
                    line: describe_grid_change(who, GridCase::EditedInMdma, current, &rekordbox),
                };
                if self.dry_run {
                    self.say(format_args!(
                        "[dry-run] Would keep MDMA's grid: {}",
                        change.line()
                    ));
                }
                changes.push(change);
            }
            GridAction::Write {
                grid: new_grid,
                case,
                retract,
            } => {
                let change = GridChange {
                    case,
                    line: describe_grid_change(who, case, current, &new_grid),
                };
                if self.dry_run {
                    self.say(format_args!("[dry-run] Would write {new_grid:?} for {who}"));
                    tally.applied += 1;
                    changes.push(change);
                    return;
                }
                // Retract the superseded grid first, so it cannot resurface when the
                // new one is retracted later.
                let retracted = match retract {
                    Some(old) => self
                        .library
                        .retract_fact_as(hash, old, &self.input.source)
                        .map(|_| ()),
                    None => Ok(()),
                };
                match retracted {
                    Ok(()) => {
                        let applied_before = tally.applied;
                        self.write(tally, hash, "BeatGrid", "BeatGrid", who, new_grid);
                        if tally.applied > applied_before {
                            changes.push(change);
                        }
                    }
                    Err(e) => {
                        self.warn(format_args!("Failed to write BeatGrid for {who}: {e}"));
                        tally.failed += 1;
                    }
                }
            }
        }
    }
}

/// Import tracks and playlists from a Rekordbox XML file or a Rekordbox USB stick
///
/// Matches Rekordbox tracks to MDMA library tracks, creates playlists, and
/// optionally enriches BPM, key, beat grid, cues and energy. An XML file is matched by
/// metadata. A stick (the folder that holds PIONEER/) is read only, never written to: its
/// audio files are matched by hash first (what the node already has is the same file),
/// then by metadata. What the node deleted or purged is skipped and reported; what it does
/// not have at all is listed (its audio is not imported yet).
///
/// # Examples
///
/// ```sh
/// mdma rekordbox import rekordbox.xml
/// mdma rekordbox import rekordbox.xml --playlist imported-set
/// mdma rekordbox import rekordbox.xml --enrich --dry-run
/// mdma rekordbox import /run/media/me/STICK --all-playlists --enrich --dry-run
/// ```
#[hicli::command]
pub(crate) fn import(args: RekordboxImportArgs, ctx: &Ctx) -> Result<()> {
    let RekordboxImportArgs {
        playlist: ImportPlaylist(playlist),
        all_playlists: AllPlaylists(all_playlists),
        enrich: Enrich(enrich),
        report: ReportFile(report),
        dry_run: DryRun(dry_run),
        path: ImportPath(source),
    } = args;
    let options = ImportOptions {
        playlist,
        all_playlists,
        report,
        dry_run,
    };
    match source {
        ImportSource::Xml(path) => import_xml(&path, options, enrich, ctx),
        ImportSource::Stick(root) => import_stick(&root, options, enrich, ctx),
    }
}

/// `import` of a rekordbox XML file.
fn import_xml(
    path: &std::path::Path,
    options: ImportOptions,
    enrich: bool,
    ctx: &Ctx,
) -> Result<()> {
    // Read and parse the XML file
    let content = std::fs::read_to_string(path)
        .map_err(|e| eyre!("Failed to read {}: {}", path.display(), e))?;

    let parsed = parse_xml(&content).map_err(|e| eyre!("Failed to parse rekordbox XML: {}", e))?;

    if parsed.tracks.is_empty() {
        eprintln!("No tracks found in {}", path.display());
        return Ok(());
    }

    let results = match_tracks(&parsed.tracks, ctx)?;
    debug_assert_eq!(results.len(), parsed.tracks.len());

    // The writes (playlists, enrichment) go through the node too.
    let library = ctx.node().library()?;

    // The exchange state is read before anything is written, so that a damaged file
    // stops the import before it has changed anything (ADR-034). It is saved after.
    let (state_path, energy) = if enrich {
        let path = rekordbox_exchange::state_file(&ctx.node().env().locations)?;
        let exchange =
            rekordbox_exchange::Exchange::load(&path, &rekordbox_exchange::node_key(ctx.node())?)?;
        (
            Some(path),
            Some(rekordbox_exchange::EnergySync::new(
                exchange,
                options.dry_run,
            )),
        )
    } else {
        (None, None)
    };

    let exchange = apply_import(
        Collection {
            playlists: &parsed.playlists,
            results: &results,
            // The XML input: its source, and the precision rekordbox writes it at.
            input: ImportInput::xml(),
        },
        options,
        &library,
        energy,
        &mut std::io::stdout(),
        &mut std::io::stderr(),
    )?;
    if let (Some(path), Some(exchange)) = (state_path, exchange) {
        exchange.save(&path)?;
    }
    Ok(())
}

/// `import` of a rekordbox USB stick (ADR-057): detect, read, identify, resolve, apply.
fn import_stick(
    root: &std::path::Path,
    options: ImportOptions,
    enrich: bool,
    ctx: &Ctx,
) -> Result<()> {
    // The node comes first: it fails before any reading or hashing when it is not there.
    let library = ctx.node().library()?;
    let (mut out, mut err) = (std::io::stdout(), std::io::stderr());

    // The root is made canonical once: every file read below it must stay below it.
    let root = rekordbox_stick::StickRoot::open(root)?;
    let stick = rekordbox_stick::read_stick_root(&root, &mut err)?;
    if stick.tracks.is_empty() {
        writeln!(err, "No tracks found on {}", root.path().display())?;
        return Ok(());
    }
    let states = rekordbox_stick::identify(
        &library,
        &root,
        &stick.tracks,
        crate::upload_plan::default_cache_file(),
        &mut err,
    )?;
    let resolution = with_metadata_matcher(ctx, |by_metadata| {
        rekordbox_stick::resolve(&stick.tracks, &states, by_metadata)
    })?;
    apply_resolved(
        &stick.playlists,
        &resolution,
        options,
        enrich,
        &library,
        &mut out,
        &mut err,
    )
}

/// Say what the resolution decided, then apply the stick like any collection. The stick has
/// no exchange state: energy is merged against a fresh exchange (every base 0 stars) that is
/// never loaded or saved (ADR-057 decision 6).
fn apply_resolved(
    playlists: &[rekordbox_xml::RekordboxPlaylist],
    resolution: &rekordbox_stick::Resolution<'_>,
    options: ImportOptions,
    enrich: bool,
    library: &mdma_client::LibraryBackend,
    out: &mut impl Write,
    err: &mut impl Write,
) -> Result<()> {
    for line in resolution.summary_lines() {
        writeln!(out, "{line}")?;
    }
    for line in resolution.detail_lines() {
        writeln!(err, "{line}")?;
    }
    let energy = enrich.then(|| {
        rekordbox_exchange::EnergySync::new(
            rekordbox_exchange::Exchange::unrecorded(),
            options.dry_run,
        )
    });
    // The exchange it gives back is dropped, not saved: nothing is remembered of a stick.
    apply_import(
        Collection {
            playlists,
            results: &resolution.results,
            input: ImportInput::stick(),
        },
        options,
        library,
        energy,
        out,
        err,
    )?;
    Ok(())
}

/// The metadata ladder for one rekordbox track, as a matcher over the node's library.
fn match_by_metadata(
    track: &RekordboxTrack,
    lookup: &impl track_matcher::TrackLookup,
) -> MatchResult {
    let candidate = CandidateTrack {
        isrc: None,
        artist: if track.artist.is_empty() {
            None
        } else {
            Some(track.artist.clone())
        },
        title: if track.name.is_empty() {
            None
        } else {
            Some(track.name.clone())
        },
        duration_secs: if track.total_time > 0 {
            Some(track.total_time)
        } else {
            None
        },
    };
    track_matcher::match_track(&candidate, lookup)
}

/// Run `matching` with the metadata ladder over the node's library.
///
/// The matches become writes to the node, so they are asked of the node whatever
/// --facts says (ADR-030 §5): a stale replica would give fewer matches and the import
/// would replace a good playlist with a partial one. A failed library search is an error,
/// never "not in library".
fn with_metadata_matcher<T>(
    ctx: &Ctx,
    matching: impl FnOnce(&dyn Fn(&RekordboxTrack) -> MatchResult) -> T,
) -> Result<T> {
    let facts = Facts::Node(ctx.node());
    let lookup = LibraryTrackLookup::new(|q| facts.search(q));
    let matched = matching(&|track| match_by_metadata(track, &lookup));
    lookup.check()?;
    Ok(matched)
}

/// Match each rekordbox track to the node's library.
///
/// The one matching pass: everything in `apply_import` (summary, playlists, enrichment,
/// report) is derived from these results.
fn match_tracks<'a>(
    tracks: &'a [RekordboxTrack],
    ctx: &Ctx,
) -> Result<Vec<(&'a RekordboxTrack, MatchResult)>> {
    with_metadata_matcher(ctx, |by_metadata| {
        tracks
            .iter()
            .map(|track| (track, by_metadata(track)))
            .collect()
    })
}

/// What an import does with the matched collection.
struct ImportOptions {
    playlist: Option<SanitizedPlaylistName>,
    all_playlists: bool,
    report: Option<std::path::PathBuf>,
    dry_run: bool,
}

/// What an input stage hands the apply stage, whichever input it read: the playlists, the
/// match result of each track, and how the input states its facts. There is nothing here
/// that names an input; the apply stage has no branch on one.
struct Collection<'a> {
    playlists: &'a [rekordbox_xml::RekordboxPlaylist],
    results: &'a [(&'a RekordboxTrack, MatchResult)],
    /// The source the facts are written as, and the precision they are compared at
    /// (ADR-057 decisions 3 and 8).
    input: ImportInput,
}

/// Everything after matching: summary, report, playlists, enrichment and energy.
/// Works on the collection of any input.
///
/// With `enrich` (the exchange state, loaded) the facts and the energy are written too,
/// and the exchange to save is returned (none for a dry run, or without `enrich`). The
/// report, summaries, warnings and per-fact lines go to `out` and `err`.
fn apply_import(
    collection: Collection<'_>,
    options: ImportOptions,
    library: &mdma_client::LibraryBackend,
    enrich: Option<rekordbox_exchange::EnergySync>,
    out: &mut impl Write,
    err: &mut impl Write,
) -> Result<Option<rekordbox_exchange::Exchange>> {
    let Collection {
        playlists,
        results,
        input,
    } = collection;
    let ImportOptions {
        playlist,
        all_playlists,
        report,
        dry_run,
    } = options;

    let summary = rekordbox_report::summarize(results);
    debug_assert_eq!(summary.total(), results.len());
    // Definitive and weak matches both go into playlists and get enriched.
    let matched = rekordbox_report::matched(results);
    writeln!(out, "Matched:   {:3} tracks", matched.len())?;
    writeln!(
        out,
        "Ambiguous: {:3} tracks (need manual resolution)",
        summary.ambiguous
    )?;
    writeln!(out, "Unmatched: {:3} tracks", summary.unmatched)?;
    writeln!(
        out,
        "{} variable tempos, {} grid conflicts (no grid imported for those)",
        summary.variable_tempos, summary.grid_conflicts
    )?;
    // The grid per library track: decided once, from all its rekordbox copies.
    let grid_choices = rekordbox_report::grid_choices(results);

    // The report rows, from the same match results. The candidates' details are
    // only fetched for a report: they are not needed otherwise.
    let problems = rekordbox_report::problems(results, |hash| {
        if report.is_none() {
            return Candidate::bare(hash.clone());
        }
        match library.get_track(hash) {
            Ok(info) => Candidate::from_track(&info),
            Err(e) => Candidate::failed(hash.clone(), e.to_string()),
        }
    });
    let lookup_failures = problems
        .iter()
        .flat_map(|p| p.candidates())
        .filter(|c| c.lookup_failed())
        .count();
    // What `--all-playlists` would do with the playlists: written below, and the
    // source of the name problems in the report.
    let mut plan =
        rekordbox_report::plan_playlists(playlists, results, playlist.as_ref().map(|p| p.name()));
    let covers_playlists = all_playlists || report.is_some();
    let report_data = rekordbox_report::Report {
        problems,
        // What each playlist loses; the report covers every playlist of the collection.
        playlists: if covers_playlists {
            rekordbox_report::tally_playlists(playlists, results)
        } else {
            vec![]
        },
        // The playlists an `--all-playlists` import would write.
        issues: if covers_playlists {
            std::mem::take(&mut plan.issues)
        } else {
            rekordbox_report::NameIssues::default()
        },
    };

    if let Some(report_path) = &report {
        // Written with --dry-run too: it is a report, not a change to the library.
        std::fs::write(report_path, rekordbox_report::render_tsv(&report_data))
            .map_err(|e| eyre!("Failed to write report {}: {}", report_path.display(), e))?;
        writeln!(
            out,
            "{} unmatched, {} ambiguous, {} weak, {} shared, \
             {} variable tempos, {} grid conflicts \u{2192} report written to {}",
            summary.unmatched,
            summary.ambiguous,
            summary.weak,
            summary.shared,
            summary.variable_tempos,
            summary.grid_conflicts,
            report_path.display()
        )?;
        if lookup_failures > 0 {
            writeln!(
                err,
                "{lookup_failures} candidate lookup(s) failed; marked `<lookup failed: ..>` in the report"
            )?;
        }
    } else {
        // Print unmatched tracks to stderr
        let unmatched: Vec<&RekordboxTrack> = report_data
            .problems
            .iter()
            .filter_map(|p| match p {
                Problem::Unmatched { track, .. } => Some(*track),
                _ => None,
            })
            .collect();
        if !unmatched.is_empty() {
            writeln!(err)?;
            writeln!(err, "Unmatched tracks:")?;
            for t in &unmatched {
                let location = rekordbox_report::location_path(t);
                let filename = std::path::Path::new(&location)
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or(&location);
                writeln!(err, "  {} ({})", who(t), filename)?;
            }
        }

        // Print ambiguous tracks to stderr
        let ambiguous: Vec<(&RekordboxTrack, &[Candidate])> = report_data
            .problems
            .iter()
            .filter_map(|p| match p {
                Problem::Ambiguous {
                    track, candidates, ..
                } => Some((*track, candidates.as_slice())),
                _ => None,
            })
            .collect();
        if !ambiguous.is_empty() {
            writeln!(err)?;
            writeln!(err, "Ambiguous tracks (multiple candidates):")?;
            for (t, candidates) in &ambiguous {
                writeln!(err, "  {}", who(t))?;
                for c in candidates.iter().take(3) {
                    let h = c.hash.as_str();
                    writeln!(err, "    candidate: {}", h.get(..16).unwrap_or(h))?;
                }
            }
        }
        if summary.weak + summary.shared > 0 {
            writeln!(err)?;
            writeln!(
                err,
                "{} weak (duration differs) and {} shared (several tracks, one library track) \
                 matches are not listed; use --report to see them",
                summary.weak, summary.shared
            )?;
        }
        // Grid conflicts change what the import writes, so they are listed.
        let conflicts: Vec<&Problem> = report_data
            .problems
            .iter()
            .filter(|p| matches!(p, Problem::GridConflict { .. }))
            .collect();
        if !conflicts.is_empty() {
            writeln!(err)?;
            writeln!(err, "Grid conflicts (copies disagree; no grid imported):")?;
            for p in conflicts {
                writeln!(err, "  {}", who(p.track()))?;
            }
        }
    }

    let losing: Vec<_> = report_data
        .playlists
        .iter()
        .filter(|d| d.dropped() > 0)
        .collect();
    if !losing.is_empty() {
        writeln!(err)?;
        writeln!(
            err,
            "Playlist entries dropped (track unmatched, ambiguous or not in the collection):"
        )?;
        for d in losing {
            writeln!(err, "  {}: {}", d.playlist, d.describe())?;
        }
    }
    for c in report_data
        .issues
        .collisions
        .iter()
        .filter(|_| all_playlists)
    {
        writeln!(
            err,
            "Playlists {} all become '{}'; each replaces the one before",
            c.playlists
                .iter()
                .map(|p| format!("'{p}'"))
                .collect::<Vec<_>>()
                .join(", "),
            c.name
        )?;
    }

    let mut playlists_done = PlaylistTally::default();
    let wrote_playlists = playlist.is_some() || all_playlists;

    // Create --playlist if requested
    if let Some(arg) = playlist {
        if let Some(note) = arg.change_note() {
            writeln!(err, "{note}")?;
        }
        let name = arg.name();
        let sanitized = name.as_str();
        let hashes: Vec<ContentHash> = matched.iter().map(|(_, h)| h.clone()).collect();

        if dry_run {
            writeln!(
                out,
                "[dry-run] Would create playlist '{}' with {} tracks",
                sanitized,
                hashes.len()
            )?;
            playlists_done.written += 1;
        } else {
            let created = write_playlist(library, name, &hashes)
                .map_err(|e| eyre!("Failed to write playlist: {}", e))?;
            writeln!(
                out,
                "{}",
                format_write_outcome(sanitized, hashes.len(), created)
            )?;
            playlists_done.written += 1;
            playlists_done.replaced += usize::from(!created);
        }
    }

    // Create --all-playlists
    if all_playlists {
        for rb_playlist in &plan.nothing_matched {
            writeln!(
                err,
                "Skipping playlist '{}': no matched tracks",
                rb_playlist.name
            )?;
            playlists_done.skipped += 1;
        }
        for skipped in &report_data.issues.skipped {
            writeln!(
                err,
                "Skipping playlist '{}': {}",
                skipped.playlist, skipped.reason
            )?;
            playlists_done.skipped += 1;
        }
        for planned in &plan.writes {
            let rb_playlist = planned.source;
            let target = &planned.target;
            let resolved = &planned.hashes;
            let sanitized = target.name().as_str();

            if dry_run {
                writeln!(
                    out,
                    "[dry-run] Would create playlist '{}' (from '{}') with {} tracks",
                    sanitized,
                    rb_playlist.name,
                    resolved.len()
                )?;
                playlists_done.written += 1;
            } else {
                match write_playlist(library, target.name(), resolved) {
                    Ok(created) => {
                        writeln!(
                            out,
                            "{}",
                            format_write_outcome(sanitized, resolved.len(), created)
                        )?;
                        playlists_done.written += 1;
                        playlists_done.replaced += usize::from(!created);
                    }
                    Err(e) => {
                        writeln!(err, "Failed to write playlist '{}': {}", sanitized, e)?;
                        playlists_done.failed += 1;
                    }
                }
            }
        }
    }
    if wrote_playlists {
        writeln!(out, "{}", playlists_done.summary(dry_run))?;
    }

    // Enrich BPM/Key facts
    let mut exchange = None;
    if let Some(mut energy) = enrich {
        let report = {
            let enricher = Enricher::new(library, input, dry_run, &mut *out, &mut *err);
            enricher.matched(&matched, &grid_choices, Some(&mut energy))
        };

        // What was written (or, with --dry-run, would be), per kind of fact.
        writeln!(out, "{}", report.summary(dry_run))?;
        let grid_conflicts: Vec<&GridChange> = report
            .grid_changes
            .iter()
            .filter(|c| c.is_conflict())
            .collect();
        if !grid_conflicts.is_empty() {
            writeln!(err)?;
            writeln!(err, "Grid conflicts (rekordbox taken):")?;
            for conflict in grid_conflicts {
                writeln!(err, "{}", conflict.line())?;
            }
        }

        // Rating ↔ energy (ADR-034): stdout gets the summary, stderr the conflicts.
        let (report, to_save) = energy.finish();
        for line in &report.would {
            writeln!(out, "[dry-run] {line}")?;
        }
        writeln!(out, "{}", report.summary(dry_run))?;
        if !report.conflicts.is_empty() {
            writeln!(err)?;
            writeln!(err, "Energy conflicts (kept MDMA):")?;
            for conflict in &report.conflicts {
                writeln!(err, "{}", conflict.line())?;
            }
        }
        exchange = to_save;
    }

    Ok(exchange)
}

#[cfg(test)]
mod tests {
    use super::playlist_locations;
    use crate::rekordbox_stick::ImportSource;
    use library_ipc_client::ContentHash;
    use music_facts::MusicValue;
    use pretty_assertions::assert_eq;

    // ── argv parsing ─────────────────────────────────────────────────────────────

    use crate::test_support::{parses, run_arg, usage_error};

    // ── export tags (shared with `cdj stick`) ────────────────────────────────────

    fn facts(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    #[test]
    fn export_tags_take_the_facts_in_the_rekordbox_order() {
        let track = crate::test_support::track("abcd1234");
        let tags = super::export_tags(
            &track,
            &facts(&[
                ("RecordingYear", "2003"),
                ("FullGenre", "Detroit Techno"),
                ("Label", "L"),
                ("Comment", "nice"),
            ]),
        );
        assert_eq!(tags.year.as_deref(), Some("2003"));
        assert_eq!(tags.genre.as_deref(), Some("Detroit Techno"));
        assert_eq!(tags.label.as_deref(), Some("L"));
        assert_eq!(tags.comment.as_deref(), Some("nice"));
        // MainGenre beats FullGenre, Year beats RecordingYear.
        let tags = super::export_tags(
            &track,
            &facts(&[
                ("FullGenre", "Detroit Techno"),
                ("MainGenre", "Techno"),
                ("RecordingYear", "2003"),
                ("Year", "2021"),
            ]),
        );
        assert_eq!(tags.genre.as_deref(), Some("Techno"));
        assert_eq!(tags.year.as_deref(), Some("2021"));
    }

    #[test]
    fn export_tags_fall_back_to_what_the_node_projects_and_read_years() {
        let mut track = crate::test_support::track("abcd1234");
        track.genre = Some("House".into());
        track.label = Some("Projected".into());
        let tags = super::export_tags(&track, &[]);
        assert_eq!(tags.genre.as_deref(), Some("House"));
        assert_eq!(tags.label.as_deref(), Some("Projected"));
        assert_eq!(tags.year_number(), None);
        assert_eq!(tags.comment, None);
        let year =
            |value: &str| super::export_tags(&track, &facts(&[("Year", value)])).year_number();
        assert_eq!(year("2025"), Some(2025));
        assert_eq!(year("2019-05-02"), Some(2019));
        assert_eq!(year("soon"), None);
        assert_eq!(year(""), None);
    }

    /// ADR-053: `get_facts` lists a fact of a kind the node's build knows but this one
    /// does not as its tag and compact JSON. A JSON object or array is never a tag
    /// value, so an export takes the projected field, or nothing, instead of it.
    #[test]
    fn export_tags_ignore_the_json_of_facts_this_build_cannot_read() {
        let mut track = crate::test_support::track("abcd1234");
        track.genre = Some("House".into());
        track.label = Some("Projected".into());
        let tags = super::export_tags(
            &track,
            &facts(&[
                ("MainGenre", r#"{"parts":["Techno"]}"#),
                ("Label", r#"["L"]"#),
                ("Year", r#"{"y":2003}"#),
                ("Comment", r#"{"text":"nice"}"#),
            ]),
        );
        assert_eq!(tags.genre.as_deref(), Some("House"));
        assert_eq!(tags.label.as_deref(), Some("Projected"));
        assert_eq!(tags.year, None);
        assert_eq!(tags.comment, None);
        // A tag value that merely looks like JSON text stays a tag value.
        let tags = super::export_tags(&track, &facts(&[("Comment", "{not json")]));
        assert_eq!(tags.comment.as_deref(), Some("{not json"));
    }

    #[test]
    fn the_union_of_playlist_hashes_keeps_first_occurrences_in_order() {
        let h = |s: &str| ContentHash::new(s);
        let per_playlist = vec![
            ("a".to_string(), vec![h("aaaa1111"), h("bbbb2222")]),
            (
                "b".to_string(),
                vec![h("cccc3333"), h("bbbb2222"), h("aaaa1111")],
            ),
        ];
        assert_eq!(
            super::union_hashes(&per_playlist),
            [h("aaaa1111"), h("bbbb2222"), h("cccc3333")]
        );
    }

    #[test]
    fn export_args_parser_reads_playlists_output_format_and_replace() {
        let args = run_arg::<super::RekordboxExportArgs>(&[
            "--playlist",
            "set-1",
            "--playlist",
            "set_2",
            "--output",
            "/tmp/out",
            "--format",
            "wav",
            "--replace",
        ])
        .unwrap();
        let super::ExportSource::Playlists(playlists) = &args.source else {
            panic!("playlists expected: {:?}", args.source);
        };
        let names: Vec<&str> = playlists.iter().map(|p| p.0.as_str()).collect();
        assert_eq!(names, ["set-1", "set_2"]);
        assert_eq!(args.output.0, Some(std::path::PathBuf::from("/tmp/out")));
        assert_eq!(args.format, Some(super::ExportFormat::Wav));
        assert!(args.replace.0);

        let none = run_arg::<super::RekordboxExportArgs>(&["-"]).unwrap();
        assert_eq!(none.source, super::ExportSource::Stdin);
        assert_eq!(none.output.0, None);
        assert_eq!(none.format, None);
        assert!(!none.replace.0);
    }

    #[test]
    fn export_args_parser_validates_names_and_formats() {
        let err = run_arg::<super::RekordboxExportArgs>(&["--playlist", "has space"]).unwrap_err();
        assert!(err.contains("invalid characters"), "{err}");
        assert!(err.contains("`--playlist`"), "{err}");
        let err = run_arg::<super::RekordboxExportArgs>(&["--format", "flac", "-"]).unwrap_err();
        assert!(err.contains("`--format`"), "{err}");
        assert!(
            err.contains("expected `original`, `aiff` or `wav`"),
            "{err}"
        );
    }

    #[test]
    fn import_args_parser_reads_the_file_last() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let path = file.path().to_str().unwrap();
        let args = run_arg::<super::RekordboxImportArgs>(&[
            "--playlist",
            "My Set",
            "--all-playlists",
            "--enrich",
            "--dry-run",
            path,
        ])
        .unwrap();
        assert_eq!(args.playlist.0.unwrap().name().as_str(), "My-Set");
        assert!(args.all_playlists.0 && args.enrich.0 && args.dry_run.0);
        assert_eq!(args.path.0, ImportSource::Xml(file.path().to_path_buf()));

        assert_eq!(args.report.0, None);

        let reported = run_arg::<super::RekordboxImportArgs>(&[
            "--report",
            "/tmp/missing.tsv",
            "--dry-run",
            path,
        ])
        .unwrap();
        assert_eq!(
            reported.report.0,
            Some(std::path::PathBuf::from("/tmp/missing.tsv"))
        );
        assert!(reported.dry_run.0);

        let plain = run_arg::<super::RekordboxImportArgs>(&[path]).unwrap();
        assert_eq!(plain.report.0, None);
        assert_eq!(plain.playlist.0, None);
        assert!(!plain.all_playlists.0 && !plain.enrich.0 && !plain.dry_run.0);
    }

    #[test]
    fn import_args_parser_checks_the_file_and_the_name() {
        let err = run_arg::<super::RekordboxImportArgs>(&["/definitely/not/here.xml"]).unwrap_err();
        assert!(err.contains("does not exist"), "{err}");
        let file = tempfile::NamedTempFile::new().unwrap();
        let path = file.path().to_str().unwrap();
        let err = run_arg::<super::RekordboxImportArgs>(&["--playlist", "///", path]).unwrap_err();
        assert!(err.contains("name sanitizes to empty"), "{err}");
        assert!(run_arg::<super::RekordboxImportArgs>(&[]).is_err());
    }

    #[test]
    fn export_playlist_names_are_validated_at_parse_time() {
        for bad in ["has space", "a/b", ""] {
            let err = usage_error(&["rekordbox", "export", "--playlist", bad]);
            assert!(err.contains("couldn't parse"), "{bad:?}: {err}");
        }
        // One bad name among good ones is still rejected.
        usage_error(&[
            "rekordbox",
            "export",
            "--playlist",
            "good",
            "--playlist",
            "not good",
        ]);
    }

    #[test]
    fn export_accepts_valid_playlist_names() {
        assert_eq!(
            parses(&[
                "rekordbox",
                "export",
                "--playlist",
                "set-1",
                "--playlist",
                "set_2",
            ]),
            ["rekordbox", "export"]
        );
    }

    #[test]
    fn export_reads_stdin_only_for_a_dash() {
        assert_eq!(
            parses(&["rekordbox", "export", "-"]),
            ["rekordbox", "export"]
        );
        assert_eq!(
            parses(&["rekordbox", "export", "--format", "wav", "-"]),
            ["rekordbox", "export"]
        );
        usage_error(&["rekordbox", "export", "-", "-"]);
        let dash = run_arg::<super::RekordboxExportArgs>(&["-"]).unwrap();
        assert_eq!(dash.source, super::ExportSource::Stdin);
    }

    #[test]
    fn export_needs_exactly_one_source_of_tracks() {
        // One: playlists, or the dash.
        assert_eq!(
            parses(&["rekordbox", "export", "--playlist", "set"]),
            ["rekordbox", "export"]
        );
        assert_eq!(
            parses(&["rekordbox", "export", "--playlist", "a", "--playlist", "b"]),
            ["rekordbox", "export"]
        );
        // Neither: a usage error naming both ways.
        let neither = usage_error(&["rekordbox", "export"]);
        assert!(neither.contains("--playlist"), "{neither}");
        let neither = usage_error(&["rekordbox", "export", "--format", "wav"]);
        assert!(neither.contains("--playlist"), "{neither}");
        // Both: a usage error too, in either order.
        usage_error(&["rekordbox", "export", "--playlist", "set", "-"]);
        usage_error(&["rekordbox", "export", "-", "--playlist", "set"]);
    }

    #[test]
    fn import_rejects_a_missing_file() {
        let err = usage_error(&["rekordbox", "import", "/definitely/not/here.xml"]);
        assert!(err.contains("does not exist"), "message: {err}");
    }

    #[test]
    fn import_rejects_a_directory_that_is_not_a_stick() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_str().unwrap();
        let err = usage_error(&["rekordbox", "import", path]);
        assert!(
            err.contains(&format!(
                "`PATH`: not a rekordbox stick: {path}/PIONEER/rekordbox/export.pdb not found \
                 (an XML import takes the .xml file)"
            )),
            "message: {err}"
        );
    }

    #[test]
    fn import_playlist_that_sanitizes_to_nothing_is_rejected() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let path = file.path().to_str().unwrap();
        for bad in ["", "///", " "] {
            let err = usage_error(&["rekordbox", "import", path, "--playlist", bad]);
            assert!(err.contains("name sanitizes to empty"), "{bad:?}: {err}");
        }
    }

    #[test]
    fn import_accepts_existing_file_and_sanitizes_playlist() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let path = file.path().to_str().unwrap();
        let argv = ["rekordbox", "import", path, "--playlist", "My Set!"];
        assert_eq!(parses(&argv), ["rekordbox", "import"]);
        let args = run_arg::<super::RekordboxImportArgs>(&["--playlist", "My Set!", path]).unwrap();
        assert_eq!(args.path.0, ImportSource::Xml(file.path().to_path_buf()));
        let playlist = args.playlist.0.unwrap();
        assert_eq!(
            playlist.change_note().as_deref(),
            Some("Note: playlist name sanitized from 'My Set!' to 'My-Set'")
        );
        assert_eq!(playlist.name().as_str(), "My-Set");
    }

    // ── rating ───────────────────────────────────────────────────────────────────

    /// ADR-034: the export writes the stars of the energy as the rating (7 is 4 stars,
    /// 204), and no energy is unrated.
    #[test]
    fn export_writes_the_energy_as_a_rating() {
        let hash = format!("sha256:{}", "a".repeat(64));
        for (energy, rating) in [(None, 0), (Some(1), 51), (Some(7), 204), (Some(10), 255)] {
            let track = library_ipc_client::TrackInfo {
                energy: energy.map(|n| library_ipc_client::EnergyLevel::new(n).unwrap()),
                ..crate::test_support::track(&hash)
            };
            let built = super::build_rekordbox_track(
                &track,
                std::path::Path::new("/x/a.aiff"),
                "aiff",
                1,
                &[],
                &super::ExportedAudio::of_source(&track),
            );
            assert_eq!(built.rating, rating, "energy {energy:?}");
        }
    }

    // ── beat grid export ─────────────────────────────────────────────────────────

    fn exported_xml(track: &library_ipc_client::TrackInfo) -> String {
        let built = super::build_rekordbox_track(
            track,
            std::path::Path::new("/x/a.aiff"),
            "aiff",
            1,
            &[],
            &super::ExportedAudio::of_source(track),
        );
        rekordbox_xml::merge_export(None, vec![built], &[]).to_xml()
    }

    /// ADR-005 (amended 2026-11-20): MDMA owns the grid on export.
    #[test]
    fn export_writes_the_stored_grid_as_the_tempo() {
        let hash = format!("sha256:{}", "a".repeat(64));
        let track = library_ipc_client::TrackInfo {
            bpm: library_ipc_client::Bpm::from_u32(128).ok(),
            beat_grid: Some(library_ipc_client::BeatGridInfo {
                first_beat_ms: 18,
                bpm: library_ipc_client::Bpm::from_u32(128).unwrap(),
                beats_per_bar: 4,
            }),
            ..crate::test_support::track(&hash)
        };
        let xml = exported_xml(&track);
        assert!(
            xml.contains("<TEMPO Inizio=\"0.018\" Bpm=\"128.00\" Metro=\"4/4\" Battito=\"1\"/>"),
            "{xml}"
        );
    }

    #[test]
    fn export_of_a_track_without_a_grid_writes_no_tempo_even_with_a_bpm() {
        let hash = format!("sha256:{}", "a".repeat(64));
        let track = library_ipc_client::TrackInfo {
            bpm: library_ipc_client::Bpm::from_u32(128).ok(),
            beat_grid: None,
            ..crate::test_support::track(&hash)
        };
        let xml = exported_xml(&track);
        assert!(xml.contains("AverageBpm=\"128.00\""), "{xml}");
        assert!(!xml.contains("<TEMPO"), "no placeholder: {xml}");
    }

    // ── beat grid re-import ──────────────────────────────────────────────────────

    fn grid_value(first_beat_ms: u32) -> MusicValue {
        MusicValue::BeatGrid {
            first_beat_ms,
            bpm: library_ipc_client::Bpm::from_u32(120).unwrap(),
            beats_per_bar: 4,
        }
    }

    fn grid_info(first_beat_ms: u32) -> library_ipc_client::BeatGridInfo {
        library_ipc_client::BeatGridInfo {
            first_beat_ms,
            bpm: library_ipc_client::Bpm::from_u32(120).unwrap(),
            beats_per_bar: 4,
        }
    }

    // ── the grid decision per library track ──────────────────────────────────────

    use crate::rekordbox_report::{GridChoice, VariableCopy};
    use rekordbox_xml::xml::{Deviation, DeviationCause, TempoSet};
    use rekordbox_xml::RekordboxTrack;

    fn hash_of(c: char) -> ContentHash {
        ContentHash::new(format!("sha256:{}", c.to_string().repeat(64)))
    }

    #[test]
    fn the_grid_is_decided_once_per_library_track_however_many_copies() {
        let (one, two) = (hash_of('a'), hash_of('b'));
        let mut decided = std::collections::HashSet::new();
        let choice = GridChoice::Write(grid_value(1_000));

        // Two rekordbox copies of library track `one`: only the first acts.
        let write = super::GridAction::Write {
            grid: grid_value(1_000),
            case: super::GridCase::New,
            retract: None,
        };
        assert_eq!(
            super::plan_grid_action(&mut decided, &one, &choice, None, None, XML),
            write
        );
        assert_eq!(
            super::plan_grid_action(&mut decided, &one, &choice, None, None, XML),
            super::GridAction::Nothing,
            "the second copy of the same library track does nothing"
        );
        // Another library track is decided on its own.
        assert_eq!(
            super::plan_grid_action(&mut decided, &two, &choice, None, None, XML),
            write
        );
    }

    // ── the three-way rule: rekordbox is the source of truth for grids ───────────

    use super::{GridAction, GridCase, GridDecision};

    const XML: super::Precision = super::Precision::XML;

    fn decide(base: Option<u32>, mdma: Option<u32>, rekordbox: u32) -> GridDecision {
        super::decide_grid(
            base.map(grid_info).as_ref(),
            mdma.map(grid_info).as_ref(),
            &grid_value(rekordbox),
            XML,
        )
    }

    /// The rekordbox grid at 0.000 replaces MDMA's stale 156 ms grid; with no
    /// rekordbox-origin grid on record MDMA's counts as unedited.
    #[test]
    fn a_rekordbox_grid_at_zero_replaces_a_stale_mdma_grid() {
        assert_eq!(
            decide(None, Some(156), 0),
            GridDecision::Take(GridCase::NoEarlierImport)
        );
        let one = hash_of('a');
        let mut decided = std::collections::HashSet::new();
        assert_eq!(
            super::plan_grid_action(
                &mut decided,
                &one,
                &GridChoice::Write(grid_value(0)),
                None,
                Some(&grid_info(156)),
                XML
            ),
            GridAction::Write {
                grid: grid_value(0),
                case: GridCase::NoEarlierImport,
                retract: Some(grid_value(156))
            }
        );
    }

    #[test]
    fn an_equal_grid_writes_nothing() {
        assert_eq!(decide(None, Some(156), 156), GridDecision::Current);
        assert_eq!(decide(Some(156), Some(156), 156), GridDecision::Current);
        let one = hash_of('a');
        let mut decided = std::collections::HashSet::new();
        assert_eq!(
            super::plan_grid_action(
                &mut decided,
                &one,
                &GridChoice::Write(grid_value(156)),
                None,
                Some(&grid_info(156)),
                XML
            ),
            GridAction::Unchanged
        );
    }

    #[test]
    fn no_mdma_grid_takes_rekordboxs() {
        assert_eq!(decide(None, None, 0), GridDecision::Take(GridCase::New));
    }

    /// Case 1: MDMA unchanged since the last import, rekordbox differs.
    #[test]
    fn edited_in_rekordbox_takes_rekordboxs_grid() {
        assert_eq!(
            decide(Some(156), Some(156), 0),
            GridDecision::Take(GridCase::EditedInRekordbox)
        );
    }

    /// Case 2: MDMA edited after the last import, rekordbox still what was imported.
    #[test]
    fn edited_in_mdma_keeps_mdmas_grid_and_reports_it() {
        assert_eq!(decide(Some(156), Some(300), 156), GridDecision::KeepMdma);
        let one = hash_of('a');
        let mut decided = std::collections::HashSet::new();
        assert_eq!(
            super::plan_grid_action(
                &mut decided,
                &one,
                &GridChoice::Write(grid_value(156)),
                Some(&grid_info(156)),
                Some(&grid_info(300)),
                XML
            ),
            GridAction::KeepMdma {
                rekordbox: grid_value(156)
            }
        );
        let line = super::describe_grid_change(
            "A - T",
            GridCase::EditedInMdma,
            Some(&grid_info(300)),
            &grid_value(156),
        );
        assert!(
            line.contains("edited in MDMA after the last import; will be exported to rekordbox"),
            "{line}"
        );
    }

    /// Case 3: both changed since the last import: a conflict, rekordbox wins, said so.
    #[test]
    fn edited_in_both_takes_rekordboxs_grid_and_says_so() {
        assert_eq!(
            decide(Some(156), Some(300), 0),
            GridDecision::Take(GridCase::EditedInBoth)
        );
        let line = super::describe_grid_change(
            "A - T",
            GridCase::EditedInBoth,
            Some(&grid_info(300)),
            &grid_value(0),
        );
        assert!(
            line.starts_with("conflict: A - T: edited in both since the last import"),
            "{line}"
        );
        assert!(line.contains("rekordbox has first beat 0 ms"), "{line}");
        assert!(line.contains("MDMA has first beat 300 ms"), "{line}");
        assert!(line.contains("fact log"), "{line}");
    }

    /// Case 4: nothing edited in MDMA (no rekordbox-origin grid yet: the old August
    /// imports): rekordbox wins.
    #[test]
    fn with_no_rekordbox_origin_grid_mdma_counts_as_unedited() {
        assert_eq!(
            decide(None, Some(300), 0),
            GridDecision::Take(GridCase::NoEarlierImport)
        );
    }

    #[test]
    fn a_changed_grid_is_listed_old_to_new_with_first_beat_and_bpm() {
        let line = super::describe_grid_change(
            "Public Enemy - Fight",
            GridCase::NoEarlierImport,
            Some(&grid_info(156)),
            &grid_value(0),
        );
        assert_eq!(
            line,
            "Public Enemy - Fight: first beat 156 ms, 120.00 bpm, 4/bar \u{2192} first beat \
             0 ms, 120.00 bpm, 4/bar (rekordbox is the source of truth)"
        );
    }

    #[test]
    fn a_conflict_is_reported_once_and_writes_nothing() {
        let one = hash_of('a');
        let (a, b) = (RekordboxTrack::default(), RekordboxTrack::default());
        let choice = GridChoice::Conflict(vec![&a, &b]);
        let mut decided = std::collections::HashSet::new();
        assert_eq!(
            super::plan_grid_action(&mut decided, &one, &choice, None, None, XML),
            super::GridAction::Conflict { copies: 2 }
        );
        assert_eq!(
            super::plan_grid_action(&mut decided, &one, &choice, None, None, XML),
            super::GridAction::Nothing
        );
    }

    #[test]
    fn keeping_the_library_grid_does_nothing() {
        let one = hash_of('a');
        let mut decided = std::collections::HashSet::new();
        assert_eq!(
            super::plan_grid_action(
                &mut decided,
                &one,
                &GridChoice::Keep,
                None,
                Some(&grid_info(1_000)),
                XML
            ),
            super::GridAction::Nothing
        );
    }

    #[test]
    fn a_variable_tempo_retracts_the_library_grid_only_if_it_is_the_first_anchor() {
        let track = RekordboxTrack::default();
        let copy = VariableCopy {
            track: &track,
            deviation: Deviation {
                anchor: 1,
                cause: DeviationCause::OffGrid,
                worst_offset_ms: 20.0,
            },
            first_anchor_grid: Some(grid_value(1_000)),
        };
        let choice = GridChoice::Variable(vec![copy]);
        let one = hash_of('a');

        // The library has the truncated grid an earlier import wrote: it goes.
        let mut decided = std::collections::HashSet::new();
        assert_eq!(
            super::plan_grid_action(
                &mut decided,
                &one,
                &choice,
                None,
                Some(&grid_info(1_000)),
                XML
            ),
            super::GridAction::RetractTruncation(grid_value(1_000))
        );
        // A different library grid (corrected by hand, or another source) stays.
        let mut decided = std::collections::HashSet::new();
        assert_eq!(
            super::plan_grid_action(
                &mut decided,
                &one,
                &choice,
                None,
                Some(&grid_info(2_500)),
                XML
            ),
            super::GridAction::Nothing
        );
        // No library grid: nothing to retract.
        let mut decided = std::collections::HashSet::new();
        assert_eq!(
            super::plan_grid_action(&mut decided, &one, &choice, None, None, XML),
            super::GridAction::Nothing
        );
    }

    #[test]
    fn a_variable_tempo_retracts_the_stored_grid_when_it_agrees_within_precision() {
        let track = RekordboxTrack::default();
        let copy = VariableCopy {
            track: &track,
            deviation: Deviation {
                anchor: 1,
                cause: DeviationCause::OffGrid,
                worst_offset_ms: 20.0,
            },
            first_anchor_grid: Some(grid_value(1_230)),
        };
        let choice = GridChoice::Variable(vec![copy]);
        let mut decided = std::collections::HashSet::new();
        assert_eq!(
            super::plan_grid_action(
                &mut decided,
                &hash_of('a'),
                &choice,
                None,
                Some(&grid_info(1_234)),
                super::Precision::new(10, 1)
            ),
            GridAction::RetractTruncation(grid_value(1_234)),
            "the retract names the stored 1234 ms fact, not the input's 1230"
        );
    }

    #[test]
    fn a_first_grid_is_written_without_a_retract() {
        let mut decided = std::collections::HashSet::new();
        assert_eq!(
            super::plan_grid_action(
                &mut decided,
                &hash_of('a'),
                &GridChoice::Write(grid_value(1_000)),
                None,
                None,
                XML
            ),
            GridAction::Write {
                grid: grid_value(1_000),
                case: GridCase::New,
                retract: None
            }
        );
    }

    #[test]
    fn a_corrected_grid_retracts_the_superseded_one() {
        let mut decided = std::collections::HashSet::new();
        assert_eq!(
            super::plan_grid_action(
                &mut decided,
                &hash_of('a'),
                &GridChoice::Write(grid_value(2_500)),
                None,
                Some(&grid_info(1_000)),
                XML
            ),
            GridAction::Write {
                grid: grid_value(2_500),
                case: GridCase::NoEarlierImport,
                retract: Some(grid_value(1_000))
            }
        );
    }

    /// #122: the bit rate and sample rate come from the projected track, not from
    /// the display strings of `get_facts` ("1411 kbps", "44100 Hz"), which do not
    /// parse as numbers and used to be written as 0.
    #[test]
    fn export_writes_the_bitrate_and_sample_rate_of_the_track() {
        use library_ipc_client::{AudioProperties, Bitrate, SampleRate};
        let hash = format!("sha256:{}", "a".repeat(64));
        let track = library_ipc_client::TrackInfo {
            audio: AudioProperties {
                bitrate: Some(Bitrate::new(1411)),
                sample_rate: Some(SampleRate::new(44100)),
                ..AudioProperties::default()
            },
            ..crate::test_support::track(&hash)
        };
        // The facts as `get_facts` renders them: display strings, not numbers.
        let facts = [
            ("Bitrate".to_string(), "1411 kbps".to_string()),
            ("SampleRate".to_string(), "44100 Hz".to_string()),
        ];
        let built = super::build_rekordbox_track(
            &track,
            std::path::Path::new("/x/a.aiff"),
            "aiff",
            1,
            &facts,
            &super::ExportedAudio::of_source(&track),
        );
        let xml = rekordbox_xml::merge_export(None, vec![built], &[]).to_xml();
        assert!(xml.contains("BitRate=\"1411\""), "{xml}");
        assert!(xml.contains("SampleRate=\"44100\""), "{xml}");
    }

    /// A 96 kHz FLAC exported as 16-bit/48 kHz AIFF states the exported file's
    /// rates, not the source's.
    #[test]
    fn export_writes_the_format_of_the_exported_file_not_the_source() {
        use library_ipc_client::{AudioProperties, Bitrate, SampleRate};
        let hash = format!("sha256:{}", "a".repeat(64));
        let track = library_ipc_client::TrackInfo {
            audio: AudioProperties {
                bitrate: Some(Bitrate::new(3000)),
                sample_rate: Some(SampleRate::new(96000)),
                ..AudioProperties::default()
            },
            ..crate::test_support::track(&hash)
        };
        let built = super::build_rekordbox_track(
            &track,
            std::path::Path::new("/x/a.aiff"),
            "aiff",
            1,
            &[],
            &super::ExportedAudio::of_pcm(48000, 16, 2),
        );
        let xml = rekordbox_xml::merge_export(None, vec![built], &[]).to_xml();
        assert!(xml.contains("BitRate=\"1536\""), "{xml}");
        assert!(xml.contains("SampleRate=\"48000\""), "{xml}");
    }

    #[test]
    fn pcm_audio_is_computed_from_rate_depth_and_channels() {
        for (rate, depth, channels, kbps) in [
            (44_100, 16, 2, 1411),
            (44_100, 24, 2, 2116),
            (48_000, 16, 2, 1536),
            (48_000, 24, 2, 2304),
        ] {
            assert_eq!(
                super::ExportedAudio::of_pcm(rate, depth, channels),
                super::ExportedAudio {
                    bitrate: Some(kbps),
                    sample_rate: Some(rate)
                }
            );
        }
    }

    #[test]
    fn an_original_export_keeps_the_source_values() {
        use library_ipc_client::{AudioProperties, Bitrate, SampleRate};
        let hash = format!("sha256:{}", "a".repeat(64));
        let track = library_ipc_client::TrackInfo {
            audio: AudioProperties {
                bitrate: Some(Bitrate::new(320)),
                sample_rate: Some(SampleRate::new(44100)),
                ..AudioProperties::default()
            },
            ..crate::test_support::track(&hash)
        };
        // The path does not exist: an Original export must not read it.
        let audio = super::ExportedAudio::of_export(
            &crate::transfer::ExportFormat::Original,
            std::path::Path::new("/nonexistent/a.aiff"),
            &track,
        );
        assert_eq!(audio, super::ExportedAudio::of_source(&track));
        assert_eq!(audio.bitrate, Some(320));
    }

    /// A PCM export whose format cannot be read back states no rates rather than
    /// the source's, which describe a different file.
    #[test]
    fn an_unreadable_pcm_export_omits_the_rates() {
        let hash = format!("sha256:{}", "a".repeat(64));
        let track = crate::test_support::track(&hash);
        let audio = super::ExportedAudio::of_export(
            &crate::transfer::ExportFormat::Aiff,
            std::path::Path::new("/nonexistent/a.aiff"),
            &track,
        );
        assert_eq!(
            audio,
            super::ExportedAudio {
                bitrate: None,
                sample_rate: None
            }
        );
    }

    #[test]
    fn tonality_in_any_notation_is_a_key() {
        use library_ipc_client::Key;
        for (tonality, expected) in [
            ("Abm", "G#m"),
            ("C", "C"),
            ("F#m", "F#m"),
            ("Bb", "A#"),
            ("8A", "Am"),
            ("11B", "A"),
        ] {
            let key = super::parse_tonality(tonality)
                .unwrap_or_else(|| panic!("{tonality} should parse"));
            assert_eq!(
                key,
                expected.parse::<Key>().unwrap(),
                "{tonality} vs {expected}"
            );
        }
    }

    #[test]
    fn unparseable_tonality_is_not_a_key() {
        assert_eq!(super::parse_tonality("H#"), None);
        assert_eq!(super::parse_tonality("nonsense"), None);
    }

    #[test]
    fn export_help_says_to_import_first() {
        let help = crate::test_support::help(&["rekordbox", "export", "--help"]);
        let help = help.split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(help.contains("rekordbox import --enrich"), "{help}");
        assert!(help.contains("before exporting"), "{help}");
    }

    // ── playlist entries ─────────────────────────────────────────────────────────

    /// A playlist line stored short resolves, through the library, to the track's full
    /// hash; the locations are looked up by that, and an unresolved entry has none.
    #[test]
    fn rekordbox_playlist_locations_use_canonical_hashes() {
        use library_ipc_client::{CanonicalHash, EntryError, PlaylistEntry};
        let full = ContentHash::new(format!("sha256:{}", "a".repeat(64)));
        let location = "file://localhost/tmp/export/a.aiff".to_string();
        let hash_to_location =
            rekordbox_roundtrip::build_hash_to_location(&[rekordbox_roundtrip::HashLocation {
                hash: full.clone(),
                location: location.clone(),
            }]);
        let refreshed: std::collections::HashSet<String> = [location.clone()].into_iter().collect();
        let entries = [
            PlaylistEntry::Unresolved {
                error: EntryError::Unknown {
                    hash: ContentHash::new("bbbbbbbb"),
                },
            },
            PlaylistEntry::Track {
                hash: CanonicalHash::try_from(full).unwrap(),
            },
        ];
        assert_eq!(
            playlist_locations(
                &super::entry_hashes(&entries),
                &hash_to_location,
                &refreshed
            ),
            [location]
        );
    }

    // ── case-insensitive location URI matching ───────────────────────────────────

    /// Bug 1 regression: when the existing XML round-trip produces a location URI
    /// with different case than the freshly-built URI, the playlist filter must
    /// still match it.  Before the fix, `refreshed_locations` was a case-sensitive
    /// `HashSet<&str>`, so the case-mismatched probe returned false and the track
    /// was silently dropped from the playlist.
    ///
    /// This test exercises `playlist_locations`: it builds a `refreshed_locations`
    /// set whose location uses lowercase, and a `hash_to_location` map whose
    /// location uses mixed-case (as produced by the existing-XML round-trip), then
    /// asserts that the playlist's locations vector is non-empty.
    #[test]
    fn rekordbox_export_associates_tracks_when_locations_differ_in_case() {
        // The existing XML round-trip canonicalises to a mixed-case URI.
        let hash = "sha256:abcdef1234567890aabbccddeeff00112233445566778899aabbccddeeff0011";
        let location_upper = "file://Localhost/tmp/export/Polyrytmi.aiff".to_string();
        // The freshly-emitted RefreshedTrack uses the canonical lowercase form.
        let location_lower = "file://localhost/tmp/export/polyrytmi.aiff".to_string();

        // refreshed_locations built from freshly-emitted tracks (lowercase).
        let refreshed_locations: std::collections::HashSet<String> = [location_lower.clone()]
            .into_iter()
            .map(|s| s.to_lowercase())
            .collect();

        // hash_to_location built from existing-XML round-trip (mixed-case).
        let hash_to_location: std::collections::HashMap<String, String> =
            [(hash.to_string(), location_upper.clone())]
                .into_iter()
                .collect();

        let hashes = [ContentHash::new(hash)];
        let locations = playlist_locations(&hashes, &hash_to_location, &refreshed_locations);

        assert_eq!(
            locations,
            std::slice::from_ref(&location_upper),
            "playlist must reference the track even when URI case differs between \
             existing-XML round-trip and freshly-emitted path"
        );
    }

    /// Bug 2 regression: when the existing XML holds a location URI with different
    /// case than the freshly-built URI, `merge_export` must treat them as the same
    /// track — not create a duplicate COLLECTION entry.
    #[test]
    fn rekordbox_export_does_not_duplicate_when_existing_xml_location_differs_in_case() {
        // Round 1: existing XML holds a mixed-case location.
        let loc_mixed = "file://Localhost/tmp/export/Polyrytmi.aiff".to_string();
        // Round 2: freshly-emitted RefreshedTrack uses the canonical lowercase form.
        let loc_lower = "file://localhost/tmp/export/polyrytmi.aiff".to_string();

        // Build a minimal existing library with the mixed-case location.
        let existing = rekordbox_xml::RekordboxLibrary {
            tracks: vec![rekordbox_xml::RekordboxTrack {
                track_id: 1,
                name: "Polyrytmi".to_string(),
                artist: "Carbon Based Lifeforms".to_string(),
                album: String::new(),
                genre: String::new(),
                kind: "AIFF File".to_string(),
                size: 1000,
                total_time: 360,
                average_bpm: None,
                tonality: None,
                track_number: None,
                disc_number: None,
                year: None,
                label: None,
                comment: None,
                date_added: None,
                bitrate: None,
                sample_rate: None,
                location: loc_mixed.clone(),
                tempo: TempoSet::default(),
                rating: 0,
                position_marks: vec![],
            }],
            playlists: vec![],
        };

        // Freshly-refreshed track uses the lowercase canonical URI.
        let refreshed = rekordbox_xml::RefreshedTrack {
            name: "Polyrytmi".to_string(),
            artist: "Carbon Based Lifeforms".to_string(),
            album: String::new(),
            genre: String::new(),
            kind: "AIFF File".to_string(),
            size: 1000,
            total_time: 360,
            average_bpm: None,
            tonality: None,
            track_number: None,
            disc_number: None,
            year: None,
            label: None,
            comment: None,
            date_added: None,
            bitrate: None,
            sample_rate: None,
            location: loc_lower.clone(),
            tempo: TempoSet::default(),
            rating: 0,
            position_marks: vec![],
        };

        // Without case normalisation in merge_export, the existing mixed-case
        // location and the new lowercase location are treated as different tracks,
        // yielding 2 COLLECTION entries instead of 1.
        // This test asserts the merged library has exactly ONE entry.
        let merged = rekordbox_xml::merge_export(Some(existing), vec![refreshed], &[]);

        assert_eq!(
            merged.tracks.len(),
            1,
            "merge_export must not create a duplicate when existing and refreshed \
             locations differ only in case; got tracks: {:?}",
            merged
                .tracks
                .iter()
                .map(|t| &t.location)
                .collect::<Vec<_>>()
        );
    }
}

/// `--enrich` against a library that keeps the facts it is sent and projects them back:
/// the summary must be exactly what was written, and an import repeated must write nothing.
#[cfg(test)]
mod enrich_tests {
    use super::*;
    use crate::test_support::{serve, track};
    use library_ipc_client::{
        rekordbox_source, rekordbox_usb_source, BeatGridInfo, CueInfo, LibraryRequest,
        LibraryResponse, ProtocolError,
    };
    use mdma_client::LibraryBackend;
    use pretty_assertions::assert_eq;
    use rekordbox_xml::xml::PositionMark;
    use rstest::rstest;
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};
    use track_matcher::MatchConfidence;

    fn hash() -> ContentHash {
        ContentHash::new(format!("sha256:{}", "a".repeat(64)))
    }

    /// Projects what was written the way the library does: the last BPM, key, grid and
    /// energy, every distinct cue.
    fn project(facts: &[MusicValue]) -> TrackInfo {
        let mut t = track(hash().as_str());
        for fact in facts {
            match fact.clone() {
                MusicValue::Bpm(b) => t.bpm = Some(b),
                MusicValue::Key(k) => t.key = Some(k),
                MusicValue::BeatGrid {
                    first_beat_ms,
                    bpm,
                    beats_per_bar,
                } => {
                    t.beat_grid = Some(BeatGridInfo {
                        first_beat_ms,
                        bpm,
                        beats_per_bar,
                    })
                }
                MusicValue::Energy(energy) => t.energy = Some(energy),
                MusicValue::MemoryCue {
                    position_ms,
                    kind,
                    label,
                    index,
                } => {
                    let cue = CueInfo {
                        position_ms,
                        kind,
                        label,
                        index,
                    };
                    if !t.memory_cues.contains(&cue) {
                        t.memory_cues.push(cue);
                    }
                }
                _ => {}
            }
        }
        t
    }

    /// The value of a fact the fake library was sent: rekordbox writes known values only.
    fn known(fact: library_ipc_client::OpenMusicValue) -> MusicValue {
        match fact {
            library_ipc_client::OpenMusicValue::Known(value) => value,
            other => panic!("rekordbox wrote a fact this build does not know: {other:?}"),
        }
    }

    struct FakeLibrary {
        backend: LibraryBackend,
        /// Every write and retract the library was sent.
        writes: Arc<Mutex<Vec<LibraryRequest>>>,
    }

    impl FakeLibrary {
        fn new() -> Self {
            let facts: Mutex<HashMap<String, Vec<MusicValue>>> = Mutex::new(HashMap::new());
            let writes = Arc::new(Mutex::new(Vec::new()));
            let log = writes.clone();
            let address = nng_transport::unique_inproc("rekordbox-library");
            serve(&address, move |request| {
                let request: LibraryRequest = serde_json::from_slice(request).expect("a request");
                let mut facts = facts.lock().unwrap();
                let response = match request.clone() {
                    LibraryRequest::GetTrack { hash } => LibraryResponse::Track(Box::new(project(
                        facts.get(hash.as_str()).map_or(&[][..], Vec::as_slice),
                    ))),
                    LibraryRequest::WriteFact { hash, fact, .. } => {
                        let fact = known(fact);
                        log.lock().unwrap().push(request);
                        facts
                            .entry(hash.as_str().to_owned())
                            .or_default()
                            .push(fact);
                        LibraryResponse::FactWritten
                    }
                    LibraryRequest::RetractFact { hash, fact, .. } => {
                        let fact = known(fact);
                        log.lock().unwrap().push(request);
                        let stored = facts.entry(hash.as_str().to_owned()).or_default();
                        match stored.iter().position(|f| *f == fact) {
                            Some(at) => {
                                stored.remove(at);
                                LibraryResponse::FactRetracted
                            }
                            None => LibraryResponse::NothingToRetract,
                        }
                    }
                    other => LibraryResponse::Error(ProtocolError::Internal {
                        message: format!("unexpected {other:?}"),
                    }),
                };
                serde_json::to_vec(&response).expect("a response")
            });
            Self {
                backend: LibraryBackend::connect_direct(&address).expect("connect"),
                writes,
            }
        }

        fn writes(&self) -> usize {
            self.writes.lock().unwrap().len()
        }

        /// The XML input: its source and its precision.
        fn enrich(&self, tracks: &[RekordboxTrack], dry_run: bool) -> EnrichReport {
            self.enrich_from(tracks, dry_run, ImportInput::xml())
        }

        /// Every source the library was sent a write or retract as, in order.
        fn sources(&self) -> Vec<FactSource> {
            self.writes
                .lock()
                .unwrap()
                .iter()
                .map(|request| match request {
                    LibraryRequest::WriteFact { source, .. }
                    | LibraryRequest::RetractFact { source, .. } => {
                        source.clone().expect("the import states its source")
                    }
                    other => panic!("not a write: {other:?}"),
                })
                .collect()
        }

        fn enrich_from(
            &self,
            tracks: &[RekordboxTrack],
            dry_run: bool,
            input: ImportInput,
        ) -> EnrichReport {
            let results: Vec<(&RekordboxTrack, track_matcher::MatchResult)> = tracks
                .iter()
                .map(|t| {
                    (
                        t,
                        track_matcher::MatchResult::Definitive(
                            hash(),
                            MatchConfidence::ArtistTitleDuration,
                        ),
                    )
                })
                .collect();
            let matched = rekordbox_report::matched(&results);
            let choices = rekordbox_report::grid_choices(&results);
            let (mut out, mut err) = (std::io::sink(), std::io::sink());
            Enricher::new(&self.backend, input, dry_run, &mut out, &mut err)
                .matched(&matched, &choices, None)
        }
    }

    fn rb(artist: &str, first_beat_ms: u32) -> RekordboxTrack {
        RekordboxTrack {
            name: "Sunrise".to_string(),
            artist: artist.to_string(),
            total_time: 300,
            average_bpm: Some(128.0),
            tonality: Some("8A".to_string()),
            tempo: TempoSet::single(rekordbox_roundtrip::tempo_from_grid(
                first_beat_ms,
                Bpm::from_f32(128.0).unwrap(),
                4,
            )),
            position_marks: vec![PositionMark {
                name: String::new(),
                mark_type: 0,
                start_seconds: 1.0,
                end_seconds: None,
                num: -1,
            }],
            ..RekordboxTrack::default()
        }
    }

    fn tally(applied: usize, unchanged: usize) -> Tally {
        Tally {
            applied,
            unchanged,
            ..Tally::default()
        }
    }

    #[test]
    fn the_summary_counts_exactly_the_facts_written() {
        let lib = FakeLibrary::new();
        let report = lib.enrich(&[rb("Someone", 500)], false);
        assert_eq!(
            report,
            EnrichReport {
                bpm: tally(1, 0),
                key: tally(1, 0),
                beat_grid: tally(1, 0),
                memory_cues: tally(1, 0),
                grid_changes: vec![GridChange {
                    case: GridCase::New,
                    line: "Someone - Sunrise: no grid \u{2192} first beat 500 ms, 128.00 bpm, \
                           4/bar (no grid in MDMA)"
                        .to_string()
                }],
            }
        );
        assert_eq!(report.applied(), lib.writes());
    }

    /// A rekordbox grid at 0.000 replaces MDMA's 156 ms grid, and the report lists it.
    #[test]
    fn a_grid_at_zero_replaces_mdmas_and_the_report_lists_the_change() {
        let lib = FakeLibrary::new();
        lib.enrich(&[rb("Someone", 156)], false);
        let before = lib.writes();

        let report = lib.enrich(&[rb("Someone", 0)], false);
        assert_eq!(report.beat_grid, tally(1, 0));
        assert_eq!(lib.writes() - before, 2, "one retract, one write");
        assert_eq!(
            report.grid_changes,
            vec![GridChange {
                case: GridCase::NoEarlierImport,
                line: "Someone - Sunrise: first beat 156 ms, 128.00 bpm, 4/bar \u{2192} first \
                       beat 0 ms, 128.00 bpm, 4/bar (rekordbox is the source of truth)"
                    .to_string()
            }]
        );
        let summary = report.summary(false);
        assert!(
            summary.contains("    grid: Someone - Sunrise: first beat 156 ms"),
            "{summary}"
        );

        // The same XML again: equal grid, nothing written, nothing listed.
        let again = lib.enrich(&[rb("Someone", 0)], false);
        assert_eq!(again.beat_grid, tally(0, 1));
        assert!(again.grid_changes.is_empty());
    }

    #[test]
    fn a_dry_run_lists_the_grid_changes_too() {
        let lib = FakeLibrary::new();
        lib.enrich(&[rb("Someone", 156)], false);
        let report = lib.enrich(&[rb("Someone", 0)], true);
        assert_eq!(report.grid_changes.len(), 1);
    }

    #[test]
    fn importing_the_same_xml_again_writes_nothing_and_applies_nothing() {
        let lib = FakeLibrary::new();
        let tracks = [rb("Someone", 500)];
        lib.enrich(&tracks, false);
        let written = lib.writes();

        let again = lib.enrich(&tracks, false);
        assert_eq!(lib.writes(), written, "no fact is written twice");
        assert_eq!(again.applied(), 0);
        assert_eq!(
            again,
            EnrichReport {
                bpm: tally(0, 1),
                key: tally(0, 1),
                beat_grid: tally(0, 1),
                memory_cues: tally(0, 1),
                grid_changes: vec![],
            }
        );
    }

    /// `rb` with its one cue replaced by a memory cue named `name` at 32000 ms.
    fn rb_cue(name: &str) -> RekordboxTrack {
        let mut track = rb("Someone", 500);
        track.position_marks = vec![PositionMark {
            name: name.to_string(),
            mark_type: 0,
            start_seconds: 32.0,
            end_seconds: None,
            num: -1,
        }];
        track
    }

    /// Cue writes made by importing `second` after `first`.
    fn cue_writes_of_second(first: &str, second: &str) -> usize {
        let lib = FakeLibrary::new();
        lib.enrich(&[rb_cue(first)], false);
        lib.enrich(&[rb_cue(second)], false).memory_cues.applied
    }

    #[test]
    fn an_unlabelled_cue_matches_a_labelled_one_at_the_same_position() {
        assert_eq!(cue_writes_of_second("Drop", ""), 0);
    }

    #[test]
    fn two_different_labels_at_one_position_are_still_a_write() {
        assert_eq!(cue_writes_of_second("Drop", "Break"), 1);
    }

    #[test]
    fn a_labelled_cue_over_an_unlabelled_one_is_a_write() {
        assert_eq!(cue_writes_of_second("", "Drop"), 1);
    }

    #[test]
    fn copies_of_one_track_write_each_fact_once() {
        let lib = FakeLibrary::new();
        let report = lib.enrich(&[rb("Someone", 500), rb("Someone", 500)], false);
        assert_eq!(report.applied(), lib.writes());
        assert_eq!(report.applied(), 4);
        assert_eq!(report.bpm, tally(1, 1));
    }

    #[test]
    fn a_changed_grid_retracts_the_old_one_and_counts_one_applied() {
        let lib = FakeLibrary::new();
        lib.enrich(&[rb("Someone", 500)], false);
        let before = lib.writes();
        let report = lib.enrich(&[rb("Someone", 750)], false);
        assert_eq!(report.beat_grid, tally(1, 0));
        assert_eq!(report.applied(), 1);
        assert_eq!(lib.writes() - before, 2, "one retract, one write");
    }

    #[test]
    fn copies_that_disagree_on_the_grid_are_kept_local_and_write_no_grid() {
        let lib = FakeLibrary::new();
        let report = lib.enrich(&[rb("Someone", 500), rb("Someone", 750)], false);
        assert_eq!(
            report.beat_grid,
            Tally {
                kept_local: 1,
                ..Tally::default()
            }
        );
        assert_eq!(report.applied(), lib.writes());
    }

    #[test]
    fn a_dry_run_writes_nothing_and_says_what_it_would_apply() {
        let lib = FakeLibrary::new();
        let report = lib.enrich(&[rb("Someone", 500)], true);
        assert_eq!(lib.writes(), 0);
        assert_eq!(report.applied(), 4);
        assert!(report.summary(true).contains("would apply 1"));
    }

    #[test]
    fn a_dry_run_counts_each_fact_of_duplicate_copies_once() {
        let lib = FakeLibrary::new();
        let report = lib.enrich(&[rb("Someone", 500), rb("Someone", 500)], true);
        assert_eq!(lib.writes(), 0);
        assert_eq!(report.applied(), 4, "what the real import would write");
        assert_eq!(report.bpm, tally(1, 1));
        assert_eq!(report.memory_cues, tally(1, 1));
        assert_eq!(
            report.applied(),
            {
                let real = FakeLibrary::new();
                real.enrich(&[rb("Someone", 500), rb("Someone", 500)], false)
                    .applied()
            },
            "the dry run predicts the real run"
        );
    }

    #[test]
    fn a_bpm_that_does_not_parse_warns_and_counts_as_failed_but_zero_is_none() {
        let lib = FakeLibrary::new();
        let mut broken = rb("Someone", 500);
        broken.average_bpm = Some(5000.0);
        let report = lib.enrich(&[broken], false);
        assert_eq!(report.bpm.failed, 1);
        assert_eq!(report.bpm.applied, 0);

        // rekordbox writes AverageBpm="0.00" for a track it has not analysed: no BPM.
        let mut unanalysed = rb("Someone", 500);
        unanalysed.average_bpm = Some(0.0);
        let report = FakeLibrary::new().enrich(&[unanalysed], false);
        assert_eq!(report.bpm, Tally::default());
    }

    // ── provenance: the input stage chooses the source ───────────────────────────

    fn usb_input() -> ImportInput {
        ImportInput {
            source: rekordbox_usb_source("test"),
            precision: Precision::STICK,
        }
    }

    fn all_from(lib: &FakeLibrary, expected: &FactSource) -> bool {
        let sources = lib.sources();
        !sources.is_empty() && sources.iter().all(|s| s.same_source(expected))
    }

    #[test]
    fn the_xml_input_writes_every_fact_as_the_rekordbox_source() {
        let lib = FakeLibrary::new();
        lib.enrich(&[rb("Someone", 500)], false);
        // A changed grid: a retract and a write, both as the XML source.
        lib.enrich(&[rb("Someone", 750)], false);
        assert!(all_from(&lib, &rekordbox_source("any")));
    }

    #[test]
    fn a_stick_input_writes_and_retracts_every_fact_as_the_usb_source() {
        let lib = FakeLibrary::new();
        lib.enrich_from(&[rb("Someone", 500)], false, usb_input());
        lib.enrich_from(&[rb("Someone", 750)], false, usb_input());
        assert!(all_from(&lib, &rekordbox_usb_source("any")));
        assert!(!all_from(&lib, &rekordbox_source("any")));
    }

    #[test]
    fn the_energy_is_written_as_the_source_the_input_chose() {
        let lib = FakeLibrary::new();
        let (_, _, exchange) =
            applied_from(&lib, usb_input(), options(false), Some(fresh_energy(false)));
        assert!(exchange.is_some());
        let energy_writes = lib
            .writes
            .lock()
            .unwrap()
            .iter()
            .filter(|r| {
                matches!(r, LibraryRequest::WriteFact { fact, .. }
                    if matches!(fact, library_ipc_client::OpenMusicValue::Known(MusicValue::Energy(_))))
            })
            .count();
        assert_eq!(energy_writes, 1);
        assert!(all_from(&lib, &rekordbox_usb_source("any")));
    }

    // ── precision: compare at the precision of the incoming input ────────────────

    /// A precision with the given steps, for inputs coarser than any real one.
    fn steps(time_ms: u32, bpm_hundredths: u32) -> Precision {
        Precision::new(time_ms, bpm_hundredths)
    }

    fn input_at(precision: Precision) -> ImportInput {
        ImportInput {
            precision,
            ..ImportInput::xml()
        }
    }

    #[rstest]
    // whole ms (the stick, and the XML's 3 decimals of seconds): exact
    #[case::whole_equal(1, 1234, 1234, true)]
    #[case::whole_one_off(1, 1234, 1235, false)]
    // 10 ms steps: the current fact is rounded to the nearest 10 first
    #[case::tens_rounds_down(10, 1230, 1234, true)]
    #[case::tens_rounds_up(10, 1240, 1236, true)]
    #[case::tens_half_rounds_up(10, 1240, 1235, true)]
    #[case::tens_beyond(10, 1230, 1236, false)]
    #[case::tens_far(10, 1250, 1234, false)]
    fn a_time_is_current_when_the_fact_rounded_to_the_precision_equals_it(
        #[case] step: u32,
        #[case] incoming: u32,
        #[case] current: u32,
        #[case] expected: bool,
    ) {
        assert_eq!(steps(step, 1).same_ms(incoming, current), expected);
    }

    #[rstest]
    #[case::hundredths_equal(1, 12800, 12800, true)]
    #[case::hundredths_one_off(1, 12800, 12801, false)]
    #[case::tenths_agree(10, 12800, 12804, true)]
    #[case::tenths_beyond(10, 12800, 12806, false)]
    fn a_tempo_is_current_when_the_fact_rounded_to_the_precision_equals_it(
        #[case] step: u32,
        #[case] incoming: u32,
        #[case] current: u32,
        #[case] expected: bool,
    ) {
        // `Bpm` is built from hundredths through its f32 form (exact, ADR-057 decision 2).
        let at = |h: u32| Bpm::from_f32(h as f32 / 100.0).unwrap();
        assert_eq!(steps(1, step).same_bpm(at(incoming), at(current)), expected);
    }

    #[test]
    fn the_xml_and_stick_precisions_are_whole_ms_and_hundredths() {
        assert_eq!(Precision::XML, steps(1, 1));
        assert_eq!(Precision::STICK, steps(1, 1));
    }

    #[test]
    fn a_loop_is_the_same_cue_when_its_length_agrees_at_the_precision() {
        let at = steps(10, 1);
        let looped = |length_ms| CueKind::Loop { length_ms };
        assert!(at.same_cue_kind(&looped(2_000), &looped(2_004)));
        assert!(!at.same_cue_kind(&looped(2_000), &looped(2_006)));
        assert!(!at.same_cue_kind(&looped(2_000), &CueKind::Memory));
        assert!(at.same_cue_kind(&CueKind::Hot, &CueKind::Hot));
    }

    #[test]
    fn an_equal_grid_at_the_xml_precision_writes_nothing_and_a_different_one_is_listed() {
        let lib = FakeLibrary::new();
        lib.enrich(&[rb("Someone", 1234)], false);
        let before = lib.writes();

        // XML Inizio "1.234" is 1234 ms: the fact is current.
        let same = lib.enrich(&[rb("Someone", 1234)], false);
        assert_eq!(same.beat_grid, tally(0, 1));
        assert_eq!(lib.writes(), before);

        // "1.235" is beyond the XML's precision: written, listed old -> new.
        let other = lib.enrich(&[rb("Someone", 1235)], false);
        assert_eq!(other.beat_grid, tally(1, 0));
        assert_eq!(lib.writes() - before, 2, "one retract, one write");
        assert_eq!(
            other
                .grid_changes
                .iter()
                .map(GridChange::line)
                .collect::<Vec<_>>(),
            vec![
                "Someone - Sunrise: first beat 1234 ms, 128.00 bpm, 4/bar \u{2192} first beat \
                 1235 ms, 128.00 bpm, 4/bar (rekordbox is the source of truth)"
            ]
        );
    }

    #[test]
    fn a_grid_that_agrees_within_the_incoming_precision_writes_nothing() {
        let lib = FakeLibrary::new();
        lib.enrich(&[rb("Someone", 1234)], false);
        let before = lib.writes();
        let coarse = input_at(steps(10, 1));

        // 1234 rounds to 1230 at 10 ms: the incoming 1230 is current, the finer fact stays.
        let agrees = lib.enrich_from(&[rb("Someone", 1230)], false, coarse.clone());
        assert_eq!(agrees.beat_grid, tally(0, 1));
        assert!(agrees.grid_changes.is_empty());
        assert_eq!(lib.writes(), before, "0 writes");

        // 1250 differs beyond the precision: written, old -> new.
        let differs = lib.enrich_from(&[rb("Someone", 1250)], false, coarse);
        assert_eq!(differs.beat_grid, tally(1, 0));
        assert_eq!(differs.grid_changes.len(), 1);
        assert!(
            differs.grid_changes[0]
                .line()
                .contains("first beat 1234 ms, 128.00 bpm, 4/bar \u{2192} first beat 1250 ms"),
            "{}",
            differs.grid_changes[0].line()
        );
    }

    #[test]
    fn a_cue_that_agrees_within_the_incoming_precision_writes_nothing() {
        let at = |start_seconds: f64| {
            let mut track = rb("Someone", 500);
            track.position_marks[0].start_seconds = start_seconds;
            track
        };
        let lib = FakeLibrary::new();
        lib.enrich(&[at(32.004)], false);
        let coarse = input_at(steps(10, 1));

        // 32004 rounds to 32000 at 10 ms.
        let agrees = lib.enrich_from(&[at(32.000)], false, coarse.clone());
        assert_eq!(agrees.memory_cues, tally(0, 1));
        let differs = lib.enrich_from(&[at(32.020)], false, coarse);
        assert_eq!(differs.memory_cues, tally(1, 0));
    }

    #[test]
    fn a_bpm_that_agrees_within_the_incoming_precision_writes_nothing() {
        let with_bpm = |bpm: f32| RekordboxTrack {
            average_bpm: Some(bpm),
            ..rb("Someone", 500)
        };
        let lib = FakeLibrary::new();
        lib.enrich(&[with_bpm(128.04)], false);
        let coarse = input_at(steps(1, 10));
        let before = lib.writes();

        assert_eq!(
            lib.enrich_from(&[with_bpm(128.0)], false, coarse.clone())
                .bpm,
            tally(0, 1)
        );
        assert_eq!(lib.writes(), before, "0 writes");
        assert_eq!(
            lib.enrich_from(&[with_bpm(128.2)], false, coarse).bpm,
            tally(1, 0)
        );
    }

    #[test]
    fn the_playlist_line_counts_written_replaced_skipped_and_failed() {
        let playlists = PlaylistTally {
            written: 3,
            replaced: 1,
            skipped: 2,
            failed: 0,
        };
        assert_eq!(
            playlists.summary(false),
            "Playlists: written 3 (replaced 1), skipped 2, failed 0"
        );
        assert_eq!(
            playlists.summary(true),
            "Playlists (dry run): would write 3, skipped 2"
        );
    }

    #[test]
    fn the_summary_names_every_kind_and_outcome() {
        let report = EnrichReport {
            bpm: tally(3, 120),
            ..EnrichReport::default()
        };
        let summary = report.summary(false);
        assert!(
            summary.starts_with("Enrich (3 fact(s) written):"),
            "{summary}"
        );
        assert!(
            summary.contains(
                "BPM          applied 3, unchanged 120, kept local 0 (conflict), kept MDMA edit 0, \
                 failed 0"
            ),
            "{summary}"
        );
        for kind in ["Key", "Beat grid", "Memory cues"] {
            assert!(summary.contains(kind), "{summary}");
        }
    }

    #[test]
    fn a_track_without_artist_is_named_by_its_title() {
        assert_eq!(who(&rb("", 0)), "Sunrise");
        assert_eq!(who(&rb("  ", 0)), "Sunrise");
        assert_eq!(who(&rb("Someone", 0)), "Someone - Sunrise");
    }

    /// One matched track (id 1, a rekordbox grid at 0 ms and four stars), one the library
    /// does not have (id 2), and a playlist of both.
    fn collection() -> (Vec<RekordboxTrack>, Vec<rekordbox_xml::RekordboxPlaylist>) {
        let mut matched = rb("Someone", 0);
        matched.track_id = 1;
        matched.rating = 204;
        let lost = RekordboxTrack {
            track_id: 2,
            name: "Lost".to_string(),
            artist: "Nobody".to_string(),
            location: "file://localhost/music/lost.mp3".to_string(),
            ..RekordboxTrack::default()
        };
        let playlist = rekordbox_xml::RekordboxPlaylist {
            name: "Warm up".to_string(),
            track_ids: vec![1, 2],
        };
        (vec![matched, lost], vec![playlist])
    }

    /// What `apply_import` printed to stdout and to stderr for `collection()`, and the
    /// exchange it gave back to save.
    fn applied(
        lib: &FakeLibrary,
        options: ImportOptions,
        enrich: Option<rekordbox_exchange::EnergySync>,
    ) -> (String, String, Option<rekordbox_exchange::Exchange>) {
        applied_from(lib, ImportInput::xml(), options, enrich)
    }

    /// [`applied`] for a collection that came from `input`.
    fn applied_from(
        lib: &FakeLibrary,
        input: ImportInput,
        options: ImportOptions,
        enrich: Option<rekordbox_exchange::EnergySync>,
    ) -> (String, String, Option<rekordbox_exchange::Exchange>) {
        let (tracks, playlists) = collection();
        let results = vec![
            (
                &tracks[0],
                MatchResult::Definitive(hash(), MatchConfidence::ArtistTitleDuration),
            ),
            (
                &tracks[1],
                MatchResult::NoMatch(track_matcher::NoMatchReason::NoTrackWithArtistTitle),
            ),
        ];
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let exchange = apply_import(
            Collection {
                playlists: &playlists,
                results: &results,
                input,
            },
            options,
            &lib.backend,
            enrich,
            &mut out,
            &mut err,
        )
        .expect("the import");
        (
            String::from_utf8(out).expect("utf-8"),
            String::from_utf8(err).expect("utf-8"),
            exchange,
        )
    }

    fn options(dry_run: bool) -> ImportOptions {
        ImportOptions {
            playlist: None,
            all_playlists: false,
            report: None,
            dry_run,
        }
    }

    /// A fresh exchange with the node: every base is 0 stars.
    fn fresh_energy(dry_run: bool) -> rekordbox_exchange::EnergySync {
        rekordbox_exchange::EnergySync::new(rekordbox_exchange::Exchange::new("local"), dry_run)
    }

    #[test]
    fn an_import_with_enrich_prints_the_summary_the_unmatched_and_the_grid_change() {
        let lib = FakeLibrary::new();
        lib.enrich(&[rb("Someone", 156)], false);
        let before = lib.writes();

        let (out, err, exchange) = applied(&lib, options(false), Some(fresh_energy(false)));
        assert_eq!(
            (out.as_str(), err.as_str()),
            (EXPECTED_OUT_ENRICH, EXPECTED_ERR_ENRICH)
        );
        // The grid is retracted and written, and the energy written.
        assert_eq!(lib.writes() - before, 3);
        let exchange = exchange.expect("a real run gives the exchange to save");
        assert_eq!(exchange.base(&hash()), Stars::from_rating(204));
    }

    #[test]
    fn a_dry_run_names_the_playlist_and_the_energy_it_would_write() {
        let lib = FakeLibrary::new();
        let options = ImportOptions {
            playlist: Some(SanitizedPlaylistName::new("imported").unwrap()),
            all_playlists: true,
            ..options(true)
        };

        let (out, err, exchange) = applied(&lib, options, Some(fresh_energy(true)));
        assert_eq!(
            (out.as_str(), err.as_str()),
            (EXPECTED_OUT_DRY, EXPECTED_ERR_DRY)
        );
        assert_eq!(lib.writes(), 0, "a dry run writes nothing");
        assert_eq!(exchange, None, "a dry run saves no base");
    }

    #[test]
    fn an_import_without_enrich_writes_no_facts_and_gives_no_exchange() {
        let lib = FakeLibrary::new();
        let (out, _, exchange) = applied(&lib, options(false), None);
        assert!(!out.contains("Enrich"), "{out}");
        assert_eq!(lib.writes(), 0);
        assert_eq!(exchange, None);
    }

    // ── the stick input (ADR-057): a stick built in memory, the node's answers faked ─────

    use crate::rekordbox_stick::{resolve, stick_of, FileState, Skip};
    use cdj_media::anlz::{CueSpan, HotCueSlot};
    use cdj_media::encoding::{Bpm as StickBpm, Millis};
    use cdj_media::export::{Grid, NewTrack};
    use library_ipc_client::MatchTier;

    fn hash_b() -> ContentHash {
        ContentHash::new(format!("sha256:{}", "b".repeat(64)))
    }

    fn path_of(title: &str) -> String {
        format!("/Contents/Artist/Album/{title}.aiff")
    }

    /// A four star track with a key, a tempo, a constant grid, a hot cue A and a memory cue.
    fn stick_track(title: &str) -> NewTrack {
        NewTrack {
            title: title.to_string(),
            artist: "Artist".to_string(),
            album: "Album".to_string(),
            file_name: format!("{title}.aiff"),
            sample_rate: 44_100,
            frames: 44_100 * 240,
            sample_depth: 16,
            file_size: 1_000,
            rating: 4,
            key: "8A".to_string(),
            tempo: Some(StickBpm::from_centi(12_800)),
            grid: Grid::Constant {
                first_beat: Millis::new(500),
                tempo: StickBpm::from_centi(12_800),
            },
            hot_cues: vec![(HotCueSlot::A, CueSpan::Point(Millis::new(1_234)))],
            memory_cues: vec![CueSpan::Point(Millis::new(777))],
            ..NewTrack::default()
        }
    }

    /// Five tracks, one in each bucket the node can put a file in, and what it says of them.
    fn stick_and_states() -> (pioneer_import::StickCollection, HashMap<String, FileState>) {
        let stick = stick_of(
            ["Same", "Other", "Gone", "Bin", "Lost"]
                .map(stick_track)
                .to_vec(),
        );
        let states = HashMap::from([
            (
                path_of("Same"),
                FileState::Live {
                    tier: MatchTier::Content,
                    entity: hash(),
                },
            ),
            (path_of("Other"), FileState::New),
            (path_of("Gone"), FileState::Skipped(Skip::Deleted)),
            (path_of("Bin"), FileState::Skipped(Skip::Purged)),
            (path_of("Lost"), FileState::New),
        ]);
        (stick, states)
    }

    /// The metadata ladder: the library has "Other" (as a different file), nothing else.
    fn ladder(track: &RekordboxTrack) -> MatchResult {
        if track.name == "Other" {
            MatchResult::Definitive(hash_b(), MatchConfidence::ArtistTitleDuration)
        } else {
            MatchResult::NoMatch(track_matcher::NoMatchReason::NoTrackWithArtistTitle)
        }
    }

    /// Import the stick of `stick_and_states()` with `--enrich`; what went to stdout and stderr.
    fn import_stick_into(lib: &FakeLibrary, dry_run: bool) -> (String, String) {
        let (stick, states) = stick_and_states();
        let resolution = resolve(&stick.tracks, &states, ladder);
        let (mut out, mut err) = (Vec::new(), Vec::new());
        apply_resolved(
            &stick.playlists,
            &resolution,
            options(dry_run),
            true,
            &lib.backend,
            &mut out,
            &mut err,
        )
        .expect("the import");
        (
            String::from_utf8(out).expect("utf-8"),
            String::from_utf8(err).expect("utf-8"),
        )
    }

    /// The library tracks a fact was written to, by hash.
    fn written_to(lib: &FakeLibrary) -> std::collections::BTreeSet<String> {
        lib.writes
            .lock()
            .unwrap()
            .iter()
            .filter_map(|request| match request {
                LibraryRequest::WriteFact { hash, .. } => Some(hash.as_str().to_owned()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_stick_import_writes_to_the_matched_tracks_only_as_the_usb_source() {
        let lib = FakeLibrary::new();
        let (out, err) = import_stick_into(&lib, false);

        // The same file and the other file get facts; the skipped and the unmatched get none.
        assert_eq!(
            written_to(&lib),
            [hash(), hash_b()]
                .iter()
                .map(|h| h.as_str().to_owned())
                .collect()
        );
        assert!(all_from(&lib, &rekordbox_usb_source("any")));
        assert!(!all_from(&lib, &rekordbox_source("any")));

        // The buckets are said, each with the tier or the reason.
        for line in [
            "Stick: 5 tracks",
            "  1 same file (content)",
            "  1 matched by metadata (different file)",
            "  1 skipped (deleted on the node; not matched, not uploaded)",
            "  1 skipped (purged on the node; not matched, not uploaded)",
            "Matched:     2 tracks",
            "Unmatched:   1 tracks",
        ] {
            assert!(out.contains(line), "{line}\n{out}");
        }
        for line in [
            "Matched by metadata (different file):\n  Artist - Other",
            "Skipped (deleted on the node):\n  Artist - Gone",
            "Skipped (purged on the node):\n  Artist - Bin",
            "1 tracks are not in the library; their audio is not imported yet",
            "Unmatched tracks:\n  Artist - Lost (Lost.aiff)",
        ] {
            assert!(err.contains(line), "{line}\n{err}");
        }
    }

    #[test]
    fn a_stick_import_carries_every_fact_of_the_stick() {
        let lib = FakeLibrary::new();
        import_stick_into(&lib, false);
        let facts: Vec<MusicValue> = lib
            .writes
            .lock()
            .unwrap()
            .iter()
            .filter_map(|request| match request {
                LibraryRequest::WriteFact { hash: h, fact, .. } if *h == hash() => {
                    Some(known(fact.clone()))
                }
                _ => None,
            })
            .collect();
        assert!(facts.contains(&MusicValue::Bpm(Bpm::from_f32(128.0).unwrap())));
        assert!(facts.contains(&MusicValue::BeatGrid {
            first_beat_ms: 500,
            bpm: Bpm::from_f32(128.0).unwrap(),
            beats_per_bar: 4,
        }));
        // four stars: energy 8 (ADR-034)
        assert!(
            facts.contains(&MusicValue::Energy(
                library_ipc_client::EnergyLevel::new(8).unwrap()
            )),
            "{facts:?}"
        );
        let cues = facts
            .iter()
            .filter(|f| matches!(f, MusicValue::MemoryCue { .. }))
            .count();
        assert_eq!(cues, 2, "the hot cue and the memory cue");
    }

    #[test]
    fn a_stick_dry_run_writes_nothing() {
        let lib = FakeLibrary::new();
        let (out, _) = import_stick_into(&lib, true);
        assert_eq!(lib.writes(), 0);
        assert!(out.contains("Enrich (dry run"), "{out}");
        // what it would do is what the real run does
        let real = FakeLibrary::new();
        import_stick_into(&real, false);
        // (energy has its own line, not the Enrich count: count the other writes)
        let not_energy = real
            .writes
            .lock()
            .unwrap()
            .iter()
            .filter(|request| {
                !matches!(request, LibraryRequest::WriteFact { fact, .. }
                    if matches!(fact, library_ipc_client::OpenMusicValue::Known(MusicValue::Energy(_))))
            })
            .count();
        assert!(
            out.contains(&format!("{not_energy} fact(s) would be written")),
            "{out}"
        );
    }

    #[test]
    fn a_second_stick_import_writes_nothing() {
        let lib = FakeLibrary::new();
        import_stick_into(&lib, false);
        let written = lib.writes();
        let (out, _) = import_stick_into(&lib, false);
        assert_eq!(lib.writes(), written, "{out}");
        assert!(out.contains("Enrich (0 fact(s) written):"), "{out}");
        assert!(out.contains("Energy: applied 0, cleared 0, kept local 0 (conflict)"));
    }

    /// No base is kept for a stick: an energy that disagrees is reported again on every run.
    #[test]
    fn a_stick_energy_conflict_is_reported_on_every_run() {
        let lib = FakeLibrary::new();
        lib.backend
            .write_fact_as(
                &hash(),
                MusicValue::Energy(library_ipc_client::EnergyLevel::new(2).unwrap()),
                &rekordbox_source("any"),
            )
            .unwrap();
        for _ in 0..2 {
            let (out, err) = import_stick_into(&lib, false);
            assert!(out.contains("kept local 1 (conflict)"), "{out}");
            assert!(err.contains("Energy conflicts (kept MDMA):"), "{err}");
        }
    }

    /// A stick holds hot cues A to C only (ADR-057): importing it must not take away the cues
    /// D to H an XML import gave the track. The import never retracts a cue.
    #[test]
    fn a_stick_import_never_retracts_the_cues_it_cannot_express() {
        let hot = |num: i32, start_seconds: f64| PositionMark {
            name: String::new(),
            mark_type: 0,
            start_seconds,
            end_seconds: None,
            num,
        };
        let with_cues = |marks: Vec<PositionMark>| RekordboxTrack {
            position_marks: marks,
            ..rb("Someone", 500)
        };
        let lib = FakeLibrary::new();
        // The XML has hot cues A and D (`Num` 0 and 3).
        lib.enrich(&[with_cues(vec![hot(0, 1.0), hot(3, 2.0)])], false);
        let before = lib.writes();

        // The stick has A, and moved it.
        let report = lib.enrich_from(&[with_cues(vec![hot(0, 1.5)])], false, ImportInput::stick());
        assert_eq!(report.memory_cues, tally(1, 0), "the moved cue is written");
        let requests = lib.writes.lock().unwrap();
        assert!(
            requests[before..].iter().all(|request| !matches!(
                request,
                LibraryRequest::RetractFact { fact, .. }
                    if matches!(fact, library_ipc_client::OpenMusicValue::Known(MusicValue::MemoryCue { .. }))
            )),
            "no cue is retracted: {requests:?}"
        );
    }

    const EXPECTED_OUT_ENRICH: &str = concat!(
        "Matched:     1 tracks\n",
        "Ambiguous:   0 tracks (need manual resolution)\n",
        "Unmatched:   1 tracks\n",
        "0 variable tempos, 0 grid conflicts (no grid imported for those)\n",
        "Enrich (1 fact(s) written):\n",
        "  BPM          applied 0, unchanged 1, kept local 0 (conflict), kept MDMA edit 0, failed 0\n",
        "  Key          applied 0, unchanged 1, kept local 0 (conflict), kept MDMA edit 0, failed 0\n",
        "  Beat grid    applied 1, unchanged 0, kept local 0 (conflict), kept MDMA edit 0, failed 0\n",
        "    grid: Someone - Sunrise: first beat 156 ms, 128.00 bpm, 4/bar \u{2192} first beat 0 ms, \
         128.00 bpm, 4/bar (rekordbox is the source of truth)\n",
        "  Memory cues  applied 0, unchanged 1, kept local 0 (conflict), kept MDMA edit 0, failed 0\n",
        "Energy: applied 1, cleared 0, kept local 0 (conflict), unchanged 0, failed 0\n",
    );
    const EXPECTED_ERR_ENRICH: &str =
        concat!("\n", "Unmatched tracks:\n", "  Nobody - Lost (lost.mp3)\n");
    const EXPECTED_OUT_DRY: &str = concat!(
        "Matched:     1 tracks\n",
        "Ambiguous:   0 tracks (need manual resolution)\n",
        "Unmatched:   1 tracks\n",
        "0 variable tempos, 0 grid conflicts (no grid imported for those)\n",
        "[dry-run] Would create playlist 'imported' with 1 tracks\n",
        "[dry-run] Would create playlist 'Warm-up' (from 'Warm up') with 1 tracks\n",
        "Playlists (dry run): would write 2, skipped 0\n",
        "[dry-run] Would write BPM 128 for Someone - Sunrise\n",
        "[dry-run] Would write Key 8A for Someone - Sunrise\n",
        "[dry-run] Would write BeatGrid { first_beat_ms: 0, bpm: Bpm(12800), beats_per_bar: 4 } \
         for Someone - Sunrise\n",
        "[dry-run] Would write Cue Memory @1000ms for Someone - Sunrise\n",
        "Enrich (dry run, nothing written; 4 fact(s) would be written):\n",
        "  BPM          would apply 1, unchanged 0, kept local 0 (conflict), kept MDMA edit 0, failed 0\n",
        "  Key          would apply 1, unchanged 0, kept local 0 (conflict), kept MDMA edit 0, failed 0\n",
        "  Beat grid    would apply 1, unchanged 0, kept local 0 (conflict), kept MDMA edit 0, failed 0\n",
        "    grid: Someone - Sunrise: no grid \u{2192} first beat 0 ms, 128.00 bpm, 4/bar \
         (no grid in MDMA)\n",
        "  Memory cues  would apply 1, unchanged 0, kept local 0 (conflict), kept MDMA edit 0, failed 0\n",
        "[dry-run] Would apply energy 8 (4\u{2605}) for Someone - Sunrise\n",
        "Energy: would apply 1, would clear 0, kept local 0 (conflict), unchanged 0, failed 0\n",
    );
    const EXPECTED_ERR_DRY: &str = concat!(
        "\n",
        "Unmatched tracks:\n",
        "  Nobody - Lost (lost.mp3)\n",
        "\n",
        "Playlist entries dropped (track unmatched, ambiguous or not in the collection):\n",
        "  Warm up: 1 of 2 entries (1 unmatched, 0 ambiguous, 0 not in collection)\n",
    );
}
