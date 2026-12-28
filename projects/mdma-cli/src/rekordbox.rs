use crate::args::{DryRun, OutputDir, PlaylistArg, StdinDash};
use crate::ctx::Ctx;
use crate::import_view::{LiveKey, LiveLine, Sleeper};
use crate::interrupt::{Pace, INTERRUPTED_EXIT_CODE};
use crate::output::library_error;
use crate::rekordbox_exchange;
use crate::rekordbox_stick::{self, ImportPath, ImportSource};
use crate::stdin::{require_stdin_hashes_or_usage, resolve_tracks_or_abort};
use crate::transfer::{
    build_http_client, download_tracks, existing_location_set, export_dest_path_checked,
    export_extension, lossy_to_pcm_warnings, path_cost, resolve_export_format, DownloadOutcome,
    ExportFormat, ExportFormats, MAX_LOCATION_URI_BYTES,
};
use crate::upload_plan::require_known_files;
use crate::upload_send::HttpPutter;
use bpaf::{construct, Parser};
use client_facts::{Facts, FactsError};
use color_eyre::eyre::{bail, eyre};
use color_eyre::Result;
use hicli::{Arg, Choice, Failure, Success};
use library_ipc_client::{track_hashes, unresolved_entries};
use library_ipc_client::{CanonicalHash, ContentHash, InboxPath, PlaylistEntry, TrackInfo};
use library_scan::{HashCache, KeyScheme, ScanFile};
use library_search::TrackQuery;
use mdma_client::LibraryBackend;
use music_facts::MusicValue;
use playlist_import::{LibraryTrackLookup, SanitizedPlaylistName};
use rekordbox_import::host::{self, RunWith, StickHost, Transport};
use rekordbox_import::job::{Event, Job, Summary};
use rekordbox_import::stick::{read_stick_files, resolve};
use rekordbox_import::{
    apply_import, match_tracks, plan_resolved, resolve_playlist_names, with_metadata_matcher,
    words, Collection, EnergySync, ImportError, ImportInput, ImportOptions, NameError, Origin,
    Phase, PlanOptions, Progress,
};
use rekordbox_import_report::{Kinds, Mode, Orphaned, PlaylistSelection, Selection};
use rekordbox_roundtrip::Stars;
use rekordbox_xml::parse_xml;
use rekordbox_xml::xml::TempoSet;
use rekordbox_xml::RekordboxTrack;
use std::collections::HashSet;
use std::io::Write;
use std::str::FromStr;
use std::sync::Arc;
use stick_files::StickFiles;
use storage_primitives::ByteSize;

/// MDMA playlist to export; repeat for several (or give `-` instead to read hashes from stdin)
#[derive(Debug, Clone, PartialEq, Eq, Arg)]
#[arg(long = "playlist", metavar = "PLAYLIST")]
pub(crate) struct ExportPlaylists(pub Vec<PlaylistArg>);

/// Export only the unanalysed tracks (those without a beat grid, which rekordbox then
/// analyses for key and grid). Narrows --playlist or `-`; given alone, takes every
/// unanalysed track in the library, oldest added first. Playlists are not written to
/// rekordbox.xml in this mode: the run only adds tracks for analysis.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Arg)]
#[arg(long = "unanalysed")]
pub(crate) struct ExportUnanalysed(pub bool);

/// Export at most SIZE of audio (e.g. 500M, 20G; decimal units), counted as the size of
/// the files in the library, in the order of the playlists or stdin (alone: oldest added
/// first). The first track that would pass SIZE ends the selection; what is left is
/// reported, for a later run. Tracks already on disk count too. With a conversion to
/// aiff or wav the files come out larger than the sizes counted. Playlists are not written when
/// the selection was cut.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Arg)]
#[arg(long = "max-size", metavar = "SIZE")]
pub(crate) struct MaxSize(pub Option<ByteSize>);

/// Where the tracks of an export come from when the user names them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum GivenSource {
    /// At least one playlist.
    Playlists(Vec<PlaylistArg>),
    /// `-`: hashes read from stdin.
    Stdin,
}

/// Which of the given tracks an export keeps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AnalysisFilter {
    All,
    /// Only those without a beat grid.
    Unanalysed,
}

/// The tracks `rekordbox export` takes: what the user names, narrowed or not, or (only
/// `--unanalysed` alone) every unanalysed track of the library. A selection without a
/// source that keeps everything is not one: it cannot be built.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ExportSelection {
    Given {
        source: GivenSource,
        filter: AnalysisFilter,
    },
    UnanalysedLibrary,
}

impl Arg for ExportSelection {
    /// `--playlist PLAYLIST ...`, or `-`, and/or `--unanalysed`. A playlist and `-` do
    /// not combine; no source at all is only valid with `--unanalysed`.
    fn parser() -> impl Parser<Self> {
        let playlists = <ExportPlaylists as Arg>::parser();
        let stdin = <StdinDash as Arg>::parser().optional();
        let unanalysed = <ExportUnanalysed as Arg>::parser();
        construct!(playlists, unanalysed, stdin).parse(
            |(ExportPlaylists(playlists), ExportUnanalysed(unanalysed), stdin)| {
                let filter = if unanalysed {
                    AnalysisFilter::Unanalysed
                } else {
                    AnalysisFilter::All
                };
                match (playlists.is_empty(), stdin, filter) {
                    (false, None, filter) => Ok(Self::Given {
                        source: GivenSource::Playlists(playlists),
                        filter,
                    }),
                    (true, Some(_), filter) => Ok(Self::Given {
                        source: GivenSource::Stdin,
                        filter,
                    }),
                    (true, None, AnalysisFilter::Unanalysed) => Ok(Self::UnanalysedLibrary),
                    (false, Some(_), _) => Err("give --playlist or `-`, not both"),
                    (true, None, AnalysisFilter::All) => Err(
                        "expected --playlist PLAYLIST, `-` (read hashes from stdin) or --unanalysed",
                    ),
                }
            },
        )
    }
}

/// The tracks chosen for an export, in export order, and what that means for the
/// playlists.
#[derive(Debug)]
pub(crate) struct Chosen {
    pub(crate) tracks: Vec<TrackInfo>,
    /// The playlists (name and hashes) the tracks were chosen from; one unnamed entry for
    /// stdin or the library.
    pub(crate) groups: Vec<(String, Vec<ContentHash>)>,
    /// What `--max-size` left out.
    pub(crate) left: Size,
    /// What was chosen.
    pub(crate) taken: Size,
    /// Whether the tracks are all that was asked for: only then do playlists describe
    /// what is exported. A narrowed or cut selection would overwrite a playlist in
    /// rekordbox with a part of it.
    pub(crate) whole: bool,
}

/// A number of tracks and their size.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Size {
    pub(crate) tracks: usize,
    pub(crate) bytes: ByteSize,
    /// Tracks of the count whose size the library does not know (counted as nothing).
    pub(crate) unknown: usize,
}

/// What a selection comes to.
#[derive(Debug)]
pub(crate) enum Selected {
    Tracks(Chosen),
    /// Nothing to export, and why: not a failure.
    Nothing(&'static str),
}

const NO_UNANALYSED_IN_LIBRARY: &str = "No unanalysed tracks in the library: nothing to export.";
const NONE_OF_THEM_UNANALYSED: &str =
    "None of the selected tracks is unanalysed: nothing to export.";

/// The size of `track`'s file in the library (nothing when it does not say).
fn size_of(track: &TrackInfo) -> ByteSize {
    track.audio.file_size.unwrap_or(ByteSize::new(0))
}

/// The tracks that fit `cap` in order, and the rest: the first track that would pass it
/// ends the selection. No cap takes everything.
fn within_cap(tracks: Vec<TrackInfo>, cap: Option<ByteSize>) -> (Vec<TrackInfo>, Size, Size) {
    let mut taken = Size::default();
    let mut left = Size::default();
    let mut kept = Vec::with_capacity(tracks.len());
    let mut full = false;
    for track in tracks {
        let size = size_of(&track);
        let unknown = usize::from(track.audio.file_size.is_none());
        let would_be = taken.bytes.saturating_add(size);
        full = full || cap.is_some_and(|cap| would_be > cap);
        let (to, keep) = if full {
            (&mut left, false)
        } else {
            (&mut taken, true)
        };
        to.tracks += 1;
        to.bytes = to.bytes.saturating_add(size);
        to.unknown += unknown;
        if keep {
            kept.push(track);
        }
    }
    (kept, taken, left)
}

/// The tracks `selection` asks for, as the export takes them.
///
/// What the user names (playlists, stdin) is resolved first; the library is asked for the
/// unanalysed tracks only after, by the same query as `mdma search --unanalysed`, and the
/// named tracks are narrowed to those by full hash (a short hash on stdin is resolved by
/// the library first). `stdin` is called only when the selection reads it.
pub(crate) fn select_tracks(
    library: &LibraryBackend,
    selection: &ExportSelection,
    max_size: Option<ByteSize>,
    stdin: impl FnOnce() -> Result<Vec<ContentHash>>,
) -> Result<Selected> {
    let unanalysed_query = TrackQuery {
        unanalysed: true,
        ..TrackQuery::default()
    };
    let (groups, tracks, whole) = match selection {
        ExportSelection::UnanalysedLibrary => {
            let mut found = library.search(&unanalysed_query).map_err(library_error)?;
            if found.is_empty() {
                return Ok(Selected::Nothing(NO_UNANALYSED_IN_LIBRARY));
            }
            // Oldest added first, a stable order whatever the library answers in.
            found.sort_by(|a, b| (&a.added, &a.content_hash).cmp(&(&b.added, &b.content_hash)));
            let hashes = found.iter().map(|t| t.content_hash.clone()).collect();
            (vec![(String::new(), hashes)], found, false)
        }
        ExportSelection::Given { source, filter } => {
            let groups = match source {
                GivenSource::Playlists(playlists) => resolve_playlist_hashes(library, playlists)?,
                GivenSource::Stdin => vec![(String::new(), stdin()?)],
            };
            let hashes = union_hashes(&groups);
            if hashes.is_empty() {
                bail!("All specified playlists are empty.");
            }
            let tracks = resolve_tracks_or_abort(library, hashes)?;
            match filter {
                AnalysisFilter::All => (groups, tracks, true),
                AnalysisFilter::Unanalysed => {
                    let found: HashSet<ContentHash> = library
                        .search(&unanalysed_query)
                        .map_err(library_error)?
                        .into_iter()
                        .map(|t| t.content_hash)
                        .collect();
                    let tracks: Vec<TrackInfo> = tracks
                        .into_iter()
                        .filter(|t| found.contains(&t.content_hash))
                        .collect();
                    if tracks.is_empty() {
                        return Ok(Selected::Nothing(NONE_OF_THEM_UNANALYSED));
                    }
                    (groups, tracks, false)
                }
            }
        }
    };
    let (tracks, taken, left) = within_cap(tracks, max_size);
    if tracks.is_empty() {
        bail!(
            "The first track is larger ({}) than --max-size ({}): nothing fits.",
            left.bytes,
            max_size.unwrap_or_default()
        );
    }
    Ok(Selected::Tracks(Chosen {
        tracks,
        groups,
        left,
        taken,
        whole: whole && left.tracks == 0,
    }))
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
    pub(crate) formats: ExportFormats,
    pub(crate) replace: ReplaceXml,
    pub(crate) max_size: MaxSize,
    pub(crate) selection: ExportSelection,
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

/// Update BPM and Key facts from Rekordbox data for matched tracks (a stick always does)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Arg)]
#[arg(long = "enrich")]
pub(crate) struct Enrich(pub bool);

/// Write a TSV report of the tracks that did not match (unmatched and ambiguous, with
/// the reason and the candidates) and of the playlist entries dropped for them.
/// Also written with --dry-run.
#[derive(Debug, Clone, PartialEq, Eq, Arg)]
#[arg(long = "report", metavar = "FILE", complete = files)]
pub(crate) struct ReportFile(pub Option<std::path::PathBuf>);

/// Import only this rekordbox playlist of a stick: its name, or its full path
/// (Folder/Name) when the name is not unique; repeat for several. Orphaned tracks are left
/// out unless --orphaned all
#[derive(Debug, Clone, PartialEq, Eq, Arg)]
#[arg(long = "only-playlist", metavar = "PLAYLIST")]
pub(crate) struct OnlyPlaylists(pub Vec<String>);

/// Import this rekordbox playlist of a stick first, then everything else: its name, or its
/// full path (Folder/Name) when the name is not unique; repeat for several
#[derive(Debug, Clone, PartialEq, Eq, Arg)]
#[arg(long = "first-playlist", metavar = "PLAYLIST")]
pub(crate) struct FirstPlaylists(pub Vec<String>);

/// Which tracks of a stick that are in no playlist are imported (default: all, or none with
/// --only-playlist)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Choice, Arg)]
#[arg(long = "orphaned", metavar = "WHICH")]
pub(crate) enum OrphanedArg {
    /// Every track in no playlist
    All,
    /// No track in no playlist
    None,
}

/// A kind of a stick import that can be left out.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Choice)]
pub(crate) enum SkipKind {
    /// Writing the stick's playlists
    Playlists,
    /// Adding the stick's cues
    Cues,
    /// Merging ratings into energy
    Energy,
    /// Tags and rekordbox metadata
    Metadata,
}

/// Kinds of a stick import to leave out: playlists, cues, energy, metadata (comma-separated,
/// or repeat). BPM, key and beat grid are always imported
#[derive(Debug, Clone, PartialEq, Eq, Arg)]
#[arg(long = "skip", metavar = "KINDS")]
pub(crate) struct SkipKinds(pub Vec<SkipList>);

/// `playlists,cues`: kinds, separated by commas.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SkipList(pub Vec<SkipKind>);

impl FromStr for SkipList {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        s.split(',')
            .map(|kind| {
                let kind = kind.trim();
                // the word that is wrong, among the others
                kind.parse::<SkipKind>()
                    .map_err(|e| format!("`{kind}`: {e}"))
            })
            .collect::<Result<Vec<_>, _>>()
            .map(Self)
    }
}

/// Bring no audio from a stick: tracks the library lacks are left out (written to playlists
/// as missing)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Arg)]
#[arg(long = "no-audio")]
pub(crate) struct NoAudio(pub bool);

/// Read and compare the tracks that are probably in the library too: a track whose metadata names
/// one library track and whose file is the size of that track's audio is otherwise skipped
/// without reading it
#[derive(Debug, Clone, Copy, PartialEq, Eq, Arg)]
#[arg(long = "verify")]
pub(crate) struct Verify(pub bool);

/// Re-read only the beat grids of the stick (ADR-069): the tracks join the library by their
/// metadata, and a grid is replaced only when the library's is the stick's at legacy precision (or
/// the track has none and is probably the library's). No audio is read, hashed or copied, and
/// nothing but grids is written. Combine with `--dry-run --report FILE` to see what would change
#[derive(Debug, Clone, Copy, PartialEq, Eq, Arg)]
#[arg(long = "grids-only")]
pub(crate) struct GridsOnly(pub bool);

/// What of a stick `rekordbox import` imports: which playlists (by name, resolved against the
/// stick when it is read), which orphaned tracks and which kinds. Empty for an XML import.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct StickSelectionArgs {
    pub(crate) playlists: PlaylistChoice,
    pub(crate) orphaned: Option<OrphanedArg>,
    pub(crate) skip: HashSet<SkipKind>,
    pub(crate) no_audio: bool,
    /// `--verify`: the probable tracks are read too.
    pub(crate) verify: bool,
    /// `--grids-only`: only the beat grids are re-read.
    pub(crate) grids_only: bool,
}

/// The playlists of a stick the user named, by name or path.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) enum PlaylistChoice {
    /// Every playlist, these first.
    #[default]
    Everything,
    First(Vec<String>),
    Only(Vec<String>),
}

impl StickSelectionArgs {
    /// Whether any of it was given: an XML import takes none.
    fn given(&self) -> bool {
        *self != Self::default()
    }

    /// The selection of `stick`'s playlists: names resolved to the playlists they name (a name
    /// two playlists share is refused, with their full paths).
    pub(crate) fn selection(
        &self,
        playlists: &[rekordbox_xml::RekordboxPlaylist],
    ) -> Result<Selection, NameError> {
        let (playlists, orphaned) = match &self.playlists {
            PlaylistChoice::Everything => (PlaylistSelection::default(), Orphaned::All),
            PlaylistChoice::First(names) => (
                PlaylistSelection::All {
                    first: resolve_playlist_names(playlists, names)?,
                },
                Orphaned::All,
            ),
            PlaylistChoice::Only(names) => (
                PlaylistSelection::Only(resolve_playlist_names(playlists, names)?),
                Orphaned::None,
            ),
        };
        let orphaned = match self.orphaned {
            Some(OrphanedArg::All) => Orphaned::All,
            Some(OrphanedArg::None) => Orphaned::None,
            None => orphaned,
        };
        let on = |kind| !self.skip.contains(&kind);
        Ok(Selection {
            playlists,
            orphaned,
            mode: if self.grids_only {
                Mode::GridsOnly
            } else {
                Mode::Import(Kinds {
                    playlists: on(SkipKind::Playlists),
                    cues: on(SkipKind::Cues),
                    energy: on(SkipKind::Energy),
                    metadata: on(SkipKind::Metadata),
                    audio: !self.no_audio,
                })
            },
            // the CLI does not take exclusions yet (E3)
            exclude: Vec::new(),
            verify_probable: self.verify,
        })
    }
}

impl Arg for StickSelectionArgs {
    /// `--only-playlist` and `--first-playlist` do not combine.
    fn parser() -> impl Parser<Self> {
        let only = <OnlyPlaylists as Arg>::parser();
        let first = <FirstPlaylists as Arg>::parser();
        let orphaned = <OrphanedArg as Arg>::parser().optional();
        let skip = <SkipKinds as Arg>::parser();
        let no_audio = <NoAudio as Arg>::parser();
        let verify = <Verify as Arg>::parser();
        let grids_only = <GridsOnly as Arg>::parser();
        construct!(only, first, orphaned, skip, no_audio, verify, grids_only).parse(
            |(
                OnlyPlaylists(only),
                FirstPlaylists(first),
                orphaned,
                SkipKinds(skip),
                NoAudio(no_audio),
                Verify(verify),
                GridsOnly(grids_only),
            )| {
                if grids_only && (!skip.is_empty() || no_audio || verify) {
                    return Err(
                        "--grids-only reads no audio and writes only grids: it does not combine with --skip, --no-audio or --verify",
                    );
                }
                let playlists = match (only.is_empty(), first.is_empty()) {
                    (true, true) => PlaylistChoice::Everything,
                    (false, true) => PlaylistChoice::Only(only),
                    (true, false) => PlaylistChoice::First(first),
                    (false, false) => {
                        return Err("give --only-playlist or --first-playlist, not both")
                    }
                };
                Ok(Self {
                    playlists,
                    orphaned,
                    skip: skip.into_iter().flat_map(|SkipList(kinds)| kinds).collect(),
                    no_audio,
                    verify,
                    grids_only,
                })
            },
        )
    }
}

// Values of `rekordbox import`; the path must be an XML file or a stick's root folder and
// the playlist name is sanitised, both at parse time. The path is a positional, so it comes
// last.
#[derive(Debug, Clone, PartialEq, Eq, Arg)]
pub(crate) struct RekordboxImportArgs {
    pub(crate) playlist: ImportPlaylist,
    pub(crate) all_playlists: AllPlaylists,
    pub(crate) enrich: Enrich,
    pub(crate) report: ReportFile,
    pub(crate) selection: StickSelectionArgs,
    pub(crate) dry_run: DryRun,
    pub(crate) path: ImportPath,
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

// The tags every export of a track takes from what the node projects live in
// `pioneer_export`, where the CDJ stick and the stick import use them too.
pub(crate) use pioneer_export::{export_tags, ExportTags};

/// The first release whose node projects the tag fields of `TrackInfo` (year, comment,
/// ISRC, ...) that [`export_tags`] reads. A node older than this leaves them out, so an
/// export from it would silently write no year or comment. Set to the release that ships
/// the fields; bump it only if that release moves.
pub(crate) const TAGS_PROJECTED_SINCE: &str = "0.61.0";

/// The warning for a node of `node_version` that predates the projected tag fields; none
/// when it has them or its version cannot be read.
pub(crate) fn old_node_warning(node_version: &str) -> Option<String> {
    let node: mdma_client::Version = node_version.parse().ok()?;
    let since: mdma_client::Version = TAGS_PROJECTED_SINCE
        .parse()
        .expect("the constant is a release version");
    (node < since).then(|| {
        format!(
            "warning: the node runs {node} and does not send year, comment or genre tags \
             (from {since}); the export writes them empty. Update the node."
        )
    })
}

/// Say on stderr, once, when the node predates the projected tags (see
/// [`old_node_warning`]). A node that cannot say its version is not warned about.
pub(crate) fn warn_if_node_lacks_tags(library: &LibraryBackend) {
    if let Some(warning) = library
        .status()
        .ok()
        .and_then(|status| old_node_warning(&status.version))
    {
        eprintln!("{warning}");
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
    } = export_tags(track);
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
            TempoSet::single(rekordbox_roundtrip::tempo_from_grid(g))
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
        year: year.map(|y| y.to_string()),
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

const PLAYLISTS_NOT_WRITTEN: &str =
    "Playlists were not written to rekordbox.xml: only part of the selection was exported.";

/// What rekordbox.xml is told of the playlists: each playlist's tracks that made it into the
/// export, but only when `whole` (the export is all that was asked for). A part of a
/// playlist would overwrite the playlist in rekordbox.
fn playlist_updates(
    groups: &[(String, Vec<ContentHash>)],
    whole: bool,
    hash_to_location: &std::collections::HashMap<String, String>,
    refreshed_locations: &HashSet<String>,
) -> Vec<rekordbox_xml::PlaylistUpdate> {
    if !whole {
        return Vec::new();
    }
    groups
        .iter()
        .map(|(name, hashes)| rekordbox_xml::PlaylistUpdate {
            name: name.clone(),
            locations: playlist_locations(hashes, hash_to_location, refreshed_locations),
        })
        .collect()
}

/// `N tracks (X) exported, M tracks (Y) left for a later run.` when a cap was given.
fn cap_report(cap: Option<ByteSize>, taken: &Size, left: &Size) -> Option<String> {
    cap?;
    let unknown = taken.unknown + left.unknown;
    let note = if unknown > 0 {
        format!(" ({unknown} tracks of unknown size count as nothing)")
    } else {
        String::new()
    };
    Some(format!(
        "{} tracks ({}) exported, {} tracks ({}) left for a later run.{note}",
        taken.tracks, taken.bytes, left.tracks, left.bytes
    ))
}

/// Export tracks to Rekordbox-compatible XML + audio files
///
/// Pass one or more --playlist flags to export named playlists, or `-` to read
/// hashes from stdin (stdin is read only for `-`); not both. The rating of
/// each track is written from its energy (energy 7 is 4 stars). Run
/// `mdma rekordbox import --enrich` before exporting: a rating changed in rekordbox
/// and not yet imported is overwritten by the export. With --unanalysed only the tracks
/// without a beat grid are exported: they get no TEMPO, so rekordbox analyses them. They
/// are taken from the playlists or stdin given, or, with neither, from the whole library.
/// Such a run only adds tracks to the collection for analysis: no playlist is written to
/// rekordbox.xml (an existing one would be overwritten by a part of itself). With
/// --max-size the export stops before passing the size, and says how much is left for a
/// later run.
///
/// # Examples
///
/// ```sh
/// mdma rekordbox export --playlist my-set
/// mdma rekordbox export --playlist my-set --lossless-format aiff
/// mdma rekordbox export --unanalysed --max-size 20G
/// mdma rekordbox export --unanalysed --playlist my-set
/// mdma search --artist CBL | mdma rekordbox export -
/// ```
#[hicli::command]
pub(crate) fn export(args: RekordboxExportArgs, ctx: &Ctx) -> Result<()> {
    let RekordboxExportArgs {
        output: OutputDir(output),
        formats,
        replace: ReplaceXml(replace),
        max_size: MaxSize(max_size),
        selection,
    } = args;
    let library = ctx.node().library()?;
    warn_if_node_lacks_tags(&library);
    let output = output.unwrap_or_else(|| {
        dirs::audio_dir()
            .map(|p| p.join("mdma_rekordbox"))
            .unwrap_or_else(|| std::path::PathBuf::from("./rekordbox-export/"))
    });

    let (node, node_ip) = ctx.node().require_node()?;

    // The tracks, from the library the export reads and writes through (one backend for
    // the playlists, the tracks and the unanalysed search, so they agree).
    let Chosen {
        tracks,
        groups,
        left,
        taken,
        whole,
    } = match select_tracks(&library, &selection, max_size, || {
        require_stdin_hashes_or_usage(&[
            "Usage: mdma search --artist CBL | mdma rekordbox export -",
            "       mdma rekordbox export --playlist my-set",
            "       mdma rekordbox export --unanalysed",
        ])
    })? {
        Selected::Tracks(chosen) => chosen,
        Selected::Nothing(why) => {
            eprintln!("{why}");
            return Ok(());
        }
    };

    let http = build_http_client(&node, node_ip)?;

    // Create output directory early so we can canonicalise it for stable paths
    if let Err(e) = std::fs::create_dir_all(&output) {
        bail!("Failed to create output directory: {}", e);
    }
    let output_canon = output
        .canonicalize()
        .unwrap_or_else(|_| output.to_path_buf());

    // The format of each track: --format for all, or per source category.
    let format_of = |track: &TrackInfo| resolve_export_format(track.blob_path.as_deref(), &formats);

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
            let ext = export_extension(&format_of(&track), &track);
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

    for warning in lossy_to_pcm_warnings(&download_tracks_only, format_of) {
        eprintln!("warning: {warning}");
    }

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
        format_of,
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
            exported.push((track.content_hash.clone(), Stars::from_energy(track.energy)));
            let audio = ExportedAudio::of_export(&format_of(track), &actual_dest, track);
            refreshed.push(build_rekordbox_track(
                track,
                &actual_dest,
                &actual_ext,
                size,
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
    let playlist_updates =
        playlist_updates(&groups, whole, &hash_to_location, &refreshed_locations);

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

    let named: Vec<&(String, Vec<ContentHash>)> =
        groups.iter().filter(|(name, _)| !name.is_empty()).collect();
    match named.as_slice() {
        [] => eprintln!(
            "{}: {} tracks ({} new, {} already on disk).",
            mode_prefix, total_desired, new_count, unchanged_count
        ),
        [(name, _)] => eprintln!(
            "{}: {} tracks in playlist '{}' ({} new, {} already on disk).",
            mode_prefix, total_desired, name, new_count, unchanged_count
        ),
        // Multi-playlist summary: show per-playlist track counts.
        _ => {
            let per_playlist: Vec<String> = named
                .iter()
                .map(|(name, hs)| format!("{}: {}", name, hs.len()))
                .collect();
            eprintln!(
                "{}: {} tracks across {} playlists ({}) ({} new, {} already on disk).",
                mode_prefix,
                total_desired,
                named.len(),
                per_playlist.join(", "),
                new_count,
                unchanged_count
            );
        }
    }
    if !whole {
        eprintln!("{PLAYLISTS_NOT_WRITTEN}");
    }
    if let Some(line) = cap_report(max_size, &taken, &left) {
        eprintln!("{line}");
    }

    eprintln!(
        "Library now: {} tracks across {} playlists.",
        total_tracks, total_playlists
    );
    eprintln!("XML written to: {}", xml_path.display());

    Ok(())
}

/// Import tracks and playlists from a Rekordbox XML file or a Rekordbox USB stick
///
/// Matches Rekordbox tracks to MDMA library tracks, creates playlists, and
/// optionally enriches BPM, key, beat grid, cues and energy. An XML file is matched by
/// metadata. A stick (the folder that holds PIONEER/) is read only, never written to: its
/// audio files are matched by hash first (what the node already has is the same file),
/// then by metadata. A stick import goes track by track: the audio the node lacks is
/// uploaded (unless --no-audio), each track's BPM, key, beat grid, cues, energy and
/// metadata are applied once its audio is in the library, and each playlist is written once
/// its tracks have settled, with a `# missing:` line for each that did not. What the node
/// deleted or purged is left out and reported. Ctrl-C stops between files; running the
/// import again resumes (files the node is still converting are not sent twice).
///
/// Exits 1 when a track broke or a playlist could not be written, 130 when cancelled.
///
/// # Examples
///
/// ```sh
/// mdma rekordbox import rekordbox.xml
/// mdma rekordbox import rekordbox.xml --playlist imported-set
/// mdma rekordbox import rekordbox.xml --enrich --dry-run
/// mdma rekordbox import /run/media/me/STICK --dry-run
/// mdma rekordbox import /run/media/me/STICK --only-playlist Friday --skip energy,cues
/// mdma rekordbox import /run/media/me/STICK --first-playlist Sets/2026/Warm --no-audio
/// mdma rekordbox import /run/media/me/STICK --grids-only --dry-run --report grids.tsv
/// ```
#[hicli::command]
pub(crate) fn import(args: RekordboxImportArgs, ctx: &Ctx) -> hicli::Outcome<Success> {
    let RekordboxImportArgs {
        playlist: ImportPlaylist(playlist),
        all_playlists: AllPlaylists(all_playlists),
        enrich: Enrich(enrich),
        report: ReportFile(report),
        selection,
        dry_run: DryRun(dry_run),
        path: ImportPath(source),
    } = args;
    match source {
        ImportSource::Xml(path) => {
            if selection.given() {
                return Err(Failure::usage(
                    "--only-playlist, --first-playlist, --orphaned, --skip, --no-audio and --grids-only are for a stick",
                ));
            }
            let options = ImportOptions {
                playlist,
                all_playlists,
                report,
                dry_run,
                // The default selection: every playlist, every orphaned track, every kind.
                selection: Default::default(),
            };
            import_xml(&path, options, enrich, ctx)?;
            Ok(Success::OK)
        }
        ImportSource::Stick(root) => {
            stick_flags(playlist.is_some(), report.is_some(), dry_run)?;
            if enrich {
                eprintln!(
                    "note: a stick always applies BPM, key and beat grid; --enrich only decides for XML"
                );
            }
            if all_playlists {
                eprintln!(
                    "note: a stick writes its playlists unless --skip playlists; --all-playlists only decides for XML"
                );
            }
            import_stick(&root, &selection, report, dry_run, ctx)
        }
    }
}

/// The flags of an XML import that a stick refuses: a stick writes its own playlists (one
/// playlist of everything is XML's), and its `--report` is a report of the plan.
fn stick_flags(playlist: bool, report: bool, dry_run: bool) -> hicli::Outcome {
    if playlist {
        return Err(Failure::usage(
            "--playlist is for XML: a stick writes its own playlists (choose them with --only-playlist)",
        ));
    }
    if report && !dry_run {
        return Err(Failure::usage(
            "a stick's --report is the report of its plan: give --dry-run with it",
        ));
    }
    Ok(())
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

    let results = match_tracks(&parsed.tracks, &node_lookup(ctx))?;
    debug_assert_eq!(results.len(), parsed.tracks.len());

    // The writes (playlists, enrichment) go through the node too.
    let library = ctx.node().library()?;

    // The exchange state is read before anything is written, so that a damaged file
    // stops the import before it has changed anything (ADR-034). It is saved after.
    let (saved, energy) = if enrich {
        let path = rekordbox_exchange::state_file(&ctx.node().env().locations)?;
        let exchange =
            rekordbox_exchange::Exchange::load(&path, &rekordbox_exchange::node_key(ctx.node())?)?;
        let energy = EnergySync::new(exchange.bases().clone(), options.dry_run);
        (Some((path, exchange)), Some(energy))
    } else {
        (None, None)
    };

    let bases = apply_import(
        Collection {
            playlists: &parsed.playlists,
            results: &results,
            // The XML input: its source, and the precision rekordbox writes it at.
            input: ImportInput::xml(env!("CARGO_PKG_VERSION")),
            origin: Origin::Xml {
                file: file_name_of(path),
            },
            skipped: &[],
        },
        options,
        &library,
        energy,
        &mut ProgressLine::new().reporter(),
        &mut std::io::stdout(),
        &mut std::io::stderr(),
    )?;
    if let (Some((path, mut exchange)), Some(bases)) = (saved, bases) {
        exchange.record_import(bases);
        exchange.save(&path)?;
    }
    Ok(())
}

/// `import` of a rekordbox USB stick (ADR-057): read it, choose what `selection` says, then
/// plan it (`--dry-run`) or run the per-track job.
///
/// BPM, key and beat grid are always applied: rekordbox is the master for them on a stick, so
/// `--enrich` (which decides for XML) has no say here.
fn import_stick(
    root: &std::path::Path,
    selection: &StickSelectionArgs,
    report: Option<std::path::PathBuf>,
    dry_run: bool,
    ctx: &Ctx,
) -> hicli::Outcome<Success> {
    // The node comes first: it fails before any reading or hashing when it is not there.
    let library = ctx.node().library()?;
    let mut err = std::io::stderr();

    // Every file is read through the stick's files: read-only, and confined to the stick.
    let files = StickFiles::open(root).map_err(|error| ImportError::Read {
        path: root.to_path_buf(),
        error,
    })?;
    let stick = read_stick_files(&files)?;
    if stick.tracks.is_empty() {
        for line in rekordbox_import::words::stick_warning_lines(&stick) {
            writeln!(err, "{line}")?;
        }
        writeln!(err, "No tracks found on {}", files.root().display())?;
        return Ok(Success::OK);
    }
    // A name that is no playlist of the stick, or that two share, stops the import here.
    let selection = warnings_before_error(selection.selection(&stick.playlists), &stick, &mut err)
        .map_err(|e| Failure::usage(e.to_string()))?;
    let label = host::stick_label_of(files.root());
    // The grids-only re-read is the job itself, a dry run included: a plan would hash every file.
    if selection.mode.is_grids_only() {
        return grids_stick(
            &library, &files, &stick, selection, &label, dry_run, report, ctx,
        );
    }
    if dry_run {
        plan_stick(&library, &files, &stick, selection, report, &label, ctx)?;
        return Ok(Success::OK);
    }
    run_stick(&library, &files, &stick, selection, &label, ctx)
}

/// The plan of a stick (`--dry-run`): every file identified at once, resolved, and the stick
/// applied with nothing written.
fn plan_stick(
    library: &LibraryBackend,
    files: &StickFiles,
    stick: &pioneer_import::StickCollection,
    selection: Selection,
    report: Option<std::path::PathBuf>,
    label: &str,
    ctx: &Ctx,
) -> Result<()> {
    let (mut out, mut err) = (std::io::stdout(), std::io::stderr());
    let identified = rekordbox_stick::identify(
        library,
        files,
        &stick.tracks,
        crate::upload_plan::default_cache_file(),
        &mut err,
    );
    let states = warnings_before_error(identified, stick, &mut err)?;
    let resolved = with_metadata_matcher(&node_lookup(ctx), |by_metadata| {
        resolve(&stick.tracks, &states, by_metadata)
    });
    let resolution = warnings_before_error(resolved, stick, &mut err)?.with_warnings_of(stick);
    plan_resolved(
        &stick.playlists,
        &resolution,
        PlanOptions { report, selection },
        env!("CARGO_PKG_VERSION"),
        Origin::Stick {
            label: label.to_string(),
        },
        library,
        &mut ProgressLine::new().reporter(),
        &mut out,
        &mut err,
    )?;
    Ok(())
}

/// A real run of a stick: the per-track job (`rekordbox_import::job`) with the CLI's ports
/// (`rekordbox_stick::StickHost`): files hashed here through the OS hash cache, sent with
/// `mdma upload`'s transport, followed through the library's conversions; Ctrl-C cancels
/// between files. Exits 1 when a track broke or a playlist was not written, 130 when cancelled.
fn run_stick(
    library: &LibraryBackend,
    files: &StickFiles,
    stick: &pioneer_import::StickCollection,
    selection: Selection,
    label: &str,
    ctx: &Ctx,
) -> hicli::Outcome<Success> {
    // An old node fails now, not after the first hashing.
    require_known_files(library)?;
    let (node, ip) = ctx.node().require_node()?;
    // (no default timeout: each PUT is given one by the size of its file)
    let client = crate::transfer::build_http_client_with(&node, ip, None)?;
    let putter = HttpPutter::new(client, &format!("http://{node}/"))?;
    let put = |file: &ScanFile, sha256: &CanonicalHash, inbox: &InboxPath| {
        putter.put(file, sha256, inbox, Arc::new(|_| {}))
    };
    // hashed here, uploaded only when the library lacks it (see `rekordbox_stick`)
    let fetch = |file: &ScanFile, _: rekordbox_import::job::Keep| {
        host::hash_in_place(file, crate::interrupt::flag())
    };
    let deliver =
        |file: &ScanFile, content: &ContentHash, wanted: &InboxPath, _: Option<&host::Staged>| {
            rekordbox_stick::deliver_by_put(&put, file, content, wanted)
        };
    let discard = |_: &host::Staged| {};
    let ingest = rekordbox_stick::ingest_by_upload(library);
    run_job(
        library,
        files,
        stick,
        selection,
        label,
        false,
        None,
        Transport {
            fetch: &fetch,
            deliver: &deliver,
            discard: &discard,
            ingest: &ingest,
        },
        ctx,
    )
}

/// The grids-only re-read of a stick (`--grids-only`, ADR-069 §7): the per-track job with a
/// transport that refuses every read of an audio file. Identify joins by the metadata and never
/// reads a file, and the audio kind is off, so none is asked for; the refusal is the guarantee
/// that no file is ever hashed, copied or sent. With `dry_run`, nothing is written and `report`
/// (when given) is the report file of the rows.
#[allow(clippy::too_many_arguments)]
fn grids_stick(
    library: &LibraryBackend,
    files: &StickFiles,
    stick: &pioneer_import::StickCollection,
    selection: Selection,
    label: &str,
    dry_run: bool,
    report: Option<std::path::PathBuf>,
    ctx: &Ctx,
) -> hicli::Outcome<Success> {
    let discard = |_: &host::Staged| {};
    let (fetch, deliver, ingest) = (
        rekordbox_stick::refuse_fetch,
        rekordbox_stick::refuse_deliver,
        rekordbox_stick::refuse_ingest,
    );
    run_job(
        library,
        files,
        stick,
        selection,
        label,
        dry_run,
        report,
        Transport {
            fetch: &fetch,
            deliver: &deliver,
            discard: &discard,
            ingest: &ingest,
        },
        ctx,
    )
}

/// The per-track job of a stick over `transport`, and its report. With `dry_run` (the grids-only
/// re-read only) nothing is written; `report` is where the grid rows go as a file.
#[allow(clippy::too_many_arguments)]
fn run_job(
    library: &LibraryBackend,
    files: &StickFiles,
    stick: &pioneer_import::StickCollection,
    selection: Selection,
    label: &str,
    dry_run: bool,
    report: Option<std::path::PathBuf>,
    transport: Transport<'_>,
    ctx: &Ctx,
) -> hicli::Outcome<Success> {
    let lookup = node_lookup(ctx);
    let by_metadata = host::by_lookup(&lookup);
    // what the host goes on without is said on stderr, as the CLI says its warnings
    let warn = |line: &str| eprintln!("{line}");
    let stick_host = StickHost::new(
        library,
        files,
        stick,
        label,
        &by_metadata,
        transport,
        &warn,
        HashCache::load(crate::upload_plan::default_cache_file(), KeyScheme::path()),
    );
    let tracks = host::track_refs(stick);
    let job = Job {
        selection: &selection,
        playlists: &stick.playlists,
        tracks: &tracks,
    };
    let origin = Origin::Stick {
        label: label.to_string(),
    };
    // Ctrl-C sets the flag the job looks at between files, and ends a wait at once.
    let mut pace = Pace::new();
    let mut view = JobView::stderr(origin.clone());
    let (summary, energy) = host::run(
        &stick_host,
        &job,
        RunWith {
            mode: selection.mode,
            dry_run,
            origin: origin.clone(),
            writer_version: env!("CARGO_PKG_VERSION"),
            cancelled: &crate::interrupt::interrupted,
            sleep: &mut |wait| {
                pace.sleep(wait);
            },
            progress: &mut |event| view.event(&event),
        },
    );
    view.finish();
    Pace::release_interrupt();
    Ok(finish_run(
        stick,
        &summary,
        energy,
        &origin,
        dry_run,
        report,
        &mut std::io::stdout(),
        &mut std::io::stderr(),
    )?)
}

/// What a run says and how it ends: the report, the grids-only report file when one is asked for
/// (one row per track), and the exit.
#[allow(clippy::too_many_arguments)]
pub(crate) fn finish_run(
    stick: &pioneer_import::StickCollection,
    summary: &Summary,
    energy: Option<rekordbox_import::EnergyReport>,
    origin: &Origin,
    dry_run: bool,
    report: Option<std::path::PathBuf>,
    out: &mut impl Write,
    err: &mut impl Write,
) -> Result<Success> {
    report_run(stick, summary, energy, origin, dry_run, out, err)?;
    if let Some(path) = report {
        std::fs::write(
            &path,
            rekordbox_import::grid_report_tsv(&summary.report.grid_rows),
        )
        .map_err(|error| eyre!("Failed to write report {}: {error}", path.display()))?;
        writeln!(out, "Report: {}", path.display())?;
    }
    Ok(exit_of(summary))
}

/// Print what the run did: the report every import prints, then the job's own lines.
pub(crate) fn report_run(
    stick: &pioneer_import::StickCollection,
    summary: &Summary,
    energy: Option<rekordbox_import::EnergyReport>,
    origin: &Origin,
    dry_run: bool,
    out: &mut impl Write,
    err: &mut impl Write,
) -> std::io::Result<()> {
    let collection: Vec<&RekordboxTrack> = stick.tracks.iter().map(|t| &t.track).collect();
    let mut report = summary.import_report(&collection, energy);
    // (only the grids-only re-read runs the job as a dry run)
    report.dry_run = dry_run;
    // What the reader could not read leads the report.
    report
        .warnings
        .splice(0..0, rekordbox_import::stick::stick_warnings(stick));
    words::render(&report).print(out, err)?;
    words::job_summary(summary, origin).print(out, err)
}

/// How a run ends: cancelled (130, as every command Ctrl-C ends), a track broken or a playlist
/// not written (1, as `mdma upload` when a file did not make it), or done (0). A track left
/// out for a reason (deleted or purged on the node, ambiguous, its audio not wanted) is no
/// failure.
pub(crate) fn exit_of(summary: &Summary) -> Success {
    if summary.cancelled {
        Success::code(INTERRUPTED_EXIT_CODE)
    } else {
        let failed = summary.counts.broken > 0
            || summary
                .report
                .grid_rows
                .iter()
                .any(|row| row.verdict == rekordbox_import_report::GridVerdict::Unread)
            || summary
                .playlists
                .tally
                .is_some_and(|tally| tally.failed > 0);
        crate::output::success_unless(failed)
    }
}

/// The job's progress on stderr: its counts as the live line, every other event as a line
/// that stays, worded by `rekordbox_import::words`.
pub(crate) struct JobView {
    live: LiveLine,
    /// The stick, for what is said of a file it does not have.
    origin: Origin,
}

impl JobView {
    fn stderr(origin: Origin) -> Self {
        use std::io::IsTerminal;
        Self::new(
            Box::new(std::io::stderr()),
            std::io::stderr().is_terminal(),
            origin,
        )
    }

    pub(crate) fn new(sink: Box<dyn Write + Send>, tty: bool, origin: Origin) -> Self {
        Self {
            live: LiveLine::new(sink, tty, false, LiveKey::new(0, "importing")),
            origin,
        }
    }

    pub(crate) fn event(&mut self, event: &Event) {
        match event {
            Event::Counts(counts) => self.live.show(false, |_| words::job_counts(counts, None)),
            other => {
                if let Some(line) = words::job_event(other, &self.origin) {
                    self.live.line(&line);
                }
            }
        }
    }

    pub(crate) fn finish(&mut self) {
        self.live.finish();
    }
}

/// The last component of `path`, to name an input in the `# missing:` lines of playlists.
fn file_name_of(path: &std::path::Path) -> String {
    path.file_name().map_or_else(
        || path.display().to_string(),
        |n| n.to_string_lossy().into_owned(),
    )
}

/// `result` as it is; when it is an error, what the reader of `stick` could not read is said
/// on `err` first, because the import that would have carried those warnings never starts.
fn warnings_before_error<T, E>(
    result: std::result::Result<T, E>,
    stick: &pioneer_import::StickCollection,
    err: &mut impl Write,
) -> std::result::Result<T, E> {
    if result.is_err() {
        for line in rekordbox_import::words::stick_warning_lines(stick) {
            // The error is what matters now: a failed write of a warning does not hide it.
            let _ = writeln!(err, "{line}");
        }
    }
    result
}

/// A single updating progress line on stderr, only when stderr is a terminal (the same
/// convention as the hashing and upload progress): `\r\x1b[K` rewrites it, and the import
/// says when it is over so that the line is cleared before the report is printed.
struct ProgressLine {
    on: bool,
    shown: bool,
}

impl ProgressLine {
    fn new() -> Self {
        use std::io::IsTerminal;
        Self {
            on: std::io::stderr().is_terminal(),
            shown: false,
        }
    }

    fn update(&mut self, progress: Progress) {
        if !self.on {
            return;
        }
        if progress.phase == Phase::Done {
            if self.shown {
                eprint!("\r\x1b[K");
                self.shown = false;
            }
            return;
        }
        eprint!(
            "\r\x1b[K{} {}/{}",
            progress.phase, progress.done, progress.total
        );
        self.shown = true;
    }

    /// The callback the import takes.
    fn reporter(mut self) -> impl FnMut(Progress) {
        move |progress| self.update(progress)
    }
}

/// The metadata ladder's lookup over the node's library.
///
/// The matches become writes to the node, so they are asked of the node whatever
/// --facts says (ADR-030 §5): a stale replica would give fewer matches and the import
/// would replace a good playlist with a partial one.
fn node_lookup(
    ctx: &Ctx,
) -> LibraryTrackLookup<impl Fn(&TrackQuery) -> Result<Vec<TrackInfo>, FactsError> + '_> {
    let facts = Facts::Node(ctx.node());
    LibraryTrackLookup::new(move |query: &TrackQuery| facts.search(query))
}

#[cfg(test)]
mod tests {
    use super::playlist_locations;
    use crate::rekordbox_stick::ImportSource;
    use library_ipc_client::ContentHash;
    use pretty_assertions::assert_eq;
    use rekordbox_xml::xml::TempoSet;

    // ── stick warnings ───────────────────────────────────────────────────────────

    fn stick_with_a_warning() -> pioneer_import::StickCollection {
        pioneer_import::StickCollection {
            tracks: vec![],
            playlists: vec![],
            warnings: vec![pioneer_import::StickWarning::NoAnalysisPath { track_id: 3 }],
        }
    }

    #[test]
    fn stick_warnings_are_said_before_an_error_that_stops_the_import() {
        let mut err = Vec::new();
        let result: Result<(), &str> =
            super::warnings_before_error(Err("identify failed"), &stick_with_a_warning(), &mut err);
        assert_eq!(result, Err("identify failed"));
        let said = String::from_utf8(err).unwrap();
        assert!(said.starts_with("warning: "), "{said}");
        assert_eq!(said.lines().count(), 1, "{said}");
    }

    #[test]
    fn stick_warnings_are_left_for_the_import_when_nothing_failed() {
        let mut err = Vec::new();
        let result: Result<u8, &str> =
            super::warnings_before_error(Ok(1), &stick_with_a_warning(), &mut err);
        assert_eq!(result, Ok(1));
        assert!(err.is_empty());
    }

    // ── argv parsing ─────────────────────────────────────────────────────────────

    use crate::test_support::{parses, run_arg, usage_error};

    // ── old-node warning (shared with `cdj stick`) ───────────────────────────────

    #[test]
    fn a_node_older_than_the_projected_tags_is_warned_about_once() {
        let warning = super::old_node_warning("0.60.0").expect("an old node is warned about");
        assert!(warning.starts_with("warning: "), "{warning}");
        assert_eq!(warning.lines().count(), 1, "{warning}");
        assert_eq!(super::old_node_warning(super::TAGS_PROJECTED_SINCE), None);
        assert_eq!(super::old_node_warning("0.99.1"), None);
        // A version nobody can read is no reason to warn.
        assert_eq!(super::old_node_warning("dev"), None);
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
        let super::ExportSelection::Given {
            source: super::GivenSource::Playlists(playlists),
            filter: super::AnalysisFilter::All,
        } = &args.selection
        else {
            panic!("playlists expected: {:?}", args.selection);
        };
        let names: Vec<&str> = playlists.iter().map(|p| p.0.as_str()).collect();
        assert_eq!(names, ["set-1", "set_2"]);
        assert_eq!(args.output.0, Some(std::path::PathBuf::from("/tmp/out")));
        assert_eq!(
            args.formats,
            super::ExportFormats::All(super::ExportFormat::Wav)
        );
        assert!(args.replace.0);

        let none = run_arg::<super::RekordboxExportArgs>(&["-"]).unwrap();
        assert_eq!(none.selection, stdin(super::AnalysisFilter::All));
        assert_eq!(none.max_size.0, None);
        assert_eq!(none.output.0, None);
        assert_eq!(
            none.formats,
            super::ExportFormats::PerCategory {
                lossless: None,
                lossy: None
            }
        );
        assert!(!none.replace.0);
    }

    #[test]
    fn export_args_parser_takes_per_category_formats_and_refuses_mixing() {
        use super::{ExportFormat, ExportFormats};
        let args =
            run_arg::<super::RekordboxExportArgs>(&["--lossless-format", "aiff", "-"]).unwrap();
        assert_eq!(
            args.formats,
            ExportFormats::PerCategory {
                lossless: Some(ExportFormat::Aiff),
                lossy: None
            }
        );
        let args = run_arg::<super::RekordboxExportArgs>(&[
            "--lossless-format",
            "wav",
            "--lossy-format",
            "aiff",
            "-",
        ])
        .unwrap();
        assert_eq!(
            args.formats,
            ExportFormats::PerCategory {
                lossless: Some(ExportFormat::Wav),
                lossy: Some(ExportFormat::Aiff)
            }
        );
        let err = run_arg::<super::RekordboxExportArgs>(&[
            "--format",
            "aiff",
            "--lossy-format",
            "wav",
            "-",
        ])
        .unwrap_err();
        assert!(err.contains("cannot be combined"), "{err}");
    }

    fn track_of(blob: &str) -> super::TrackInfo {
        super::TrackInfo {
            title: Some("Song".into()),
            blob_path: Some(blob.into()),
            ..crate::test_support::track("aaaa1111")
        }
    }

    #[test]
    fn lossless_format_converts_flac_and_leaves_mp3_alone() {
        use super::{resolve_export_format, ExportFormat, ExportFormats};
        let formats = ExportFormats::PerCategory {
            lossless: Some(ExportFormat::Aiff),
            lossy: None,
        };
        let flac = track_of("ab/x.flac");
        let mp3 = track_of("ab/y.mp3");
        let f = resolve_export_format(flac.blob_path.as_deref(), &formats);
        let m = resolve_export_format(mp3.blob_path.as_deref(), &formats);
        assert_eq!(f, ExportFormat::Aiff);
        assert_eq!(m, ExportFormat::Original);
        assert_eq!(crate::transfer::lossy_to_pcm_warning(&flac, f), None);
        assert_eq!(crate::transfer::lossy_to_pcm_warning(&mp3, m), None);
    }

    #[test]
    fn format_for_all_converts_mp3_and_warns() {
        use super::{resolve_export_format, ExportFormat, ExportFormats};
        let formats = ExportFormats::All(ExportFormat::Aiff);
        let mp3 = track_of("ab/y.mp3");
        let format = resolve_export_format(mp3.blob_path.as_deref(), &formats);
        assert_eq!(format, ExportFormat::Aiff);
        let warning = crate::transfer::lossy_to_pcm_warning(&mp3, format).unwrap();
        assert!(warning.contains("lossy Song (MP3) to AIFF"), "{warning}");
        assert!(warning.contains("--lossless-format"), "{warning}");
        let flac = track_of("ab/x.flac");
        assert_eq!(crate::transfer::lossy_to_pcm_warning(&flac, format), None);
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
        assert_eq!(dash.selection, stdin(super::AnalysisFilter::All));
    }

    fn stdin(filter: super::AnalysisFilter) -> super::ExportSelection {
        super::ExportSelection::Given {
            source: super::GivenSource::Stdin,
            filter,
        }
    }

    #[test]
    fn export_unanalysed_alone_takes_the_whole_library() {
        let args = run_arg::<super::RekordboxExportArgs>(&["--unanalysed"]).unwrap();
        assert_eq!(args.selection, super::ExportSelection::UnanalysedLibrary);
        assert_eq!(
            parses(&["rekordbox", "export", "--unanalysed", "--format", "aiff"]),
            ["rekordbox", "export"]
        );
    }

    #[test]
    fn export_unanalysed_narrows_a_playlist_or_stdin() {
        let args =
            run_arg::<super::RekordboxExportArgs>(&["--playlist", "set", "--unanalysed"]).unwrap();
        assert!(matches!(
            args.selection,
            super::ExportSelection::Given {
                source: super::GivenSource::Playlists(_),
                filter: super::AnalysisFilter::Unanalysed,
            }
        ));
        let args = run_arg::<super::RekordboxExportArgs>(&["--unanalysed", "-"]).unwrap();
        assert_eq!(args.selection, stdin(super::AnalysisFilter::Unanalysed));
        // Without the flag nothing is filtered.
        let args = run_arg::<super::RekordboxExportArgs>(&["--playlist", "set"]).unwrap();
        assert!(matches!(
            args.selection,
            super::ExportSelection::Given {
                filter: super::AnalysisFilter::All,
                ..
            }
        ));
        // Still not both a playlist and stdin.
        usage_error(&[
            "rekordbox",
            "export",
            "--unanalysed",
            "--playlist",
            "set",
            "-",
        ]);
    }

    #[test]
    fn export_max_size_reads_a_size_and_rejects_text_that_is_none() {
        let args =
            run_arg::<super::RekordboxExportArgs>(&["--unanalysed", "--max-size", "20G"]).unwrap();
        assert_eq!(args.max_size.0, Some(ByteSize::new(20_000_000_000)));
        let args = run_arg::<super::RekordboxExportArgs>(&["--max-size", "500M", "-"]).unwrap();
        assert_eq!(args.max_size.0, Some(ByteSize::new(500_000_000)));
        let err = run_arg::<super::RekordboxExportArgs>(&["--max-size", "lots", "-"]).unwrap_err();
        assert!(err.contains("`--max-size`"), "{err}");
        assert!(err.contains("expected a size such as 500M or 20G"), "{err}");
    }

    #[test]
    fn export_help_says_what_unanalysed_and_max_size_do() {
        let help = crate::test_support::help(&["rekordbox", "export", "--help"]);
        let help = help.split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(help.contains("--unanalysed"), "{help}");
        assert!(help.contains("--max-size"), "{help}");
        assert!(help.contains("no playlist is written"), "{help}");
        assert!(!help.contains("Exactly one of the two"), "{help}");
    }

    // ── what is selected, against a scripted library ─────────────────────────────

    use crate::test_support::{FakeServices, Setup};
    use library_ipc_client::{
        AudioProperties, CanonicalHash, LibraryRequest, LibraryResponse, PlaylistEntry,
        ProtocolError, TrackQuery,
    };
    use std::sync::{Arc, Mutex};
    use storage_primitives::ByteSize;

    fn full(c: char) -> ContentHash {
        ContentHash::new(format!("sha256:{}", c.to_string().repeat(64)))
    }

    /// A track with its size and when it was added.
    fn sized(c: char, megabytes: u64, added: &str) -> library_ipc_client::TrackInfo {
        library_ipc_client::TrackInfo {
            audio: AudioProperties {
                file_size: Some(ByteSize::from_mb(megabytes)),
                ..AudioProperties::default()
            },
            added: Some(added.to_string()),
            ..crate::test_support::track(full(c).as_str())
        }
    }

    /// What the scripted library was asked.
    #[derive(Default)]
    struct Asked {
        /// The kind of every request, in order (`GetTrack`, `Search`, ...).
        kinds: Vec<String>,
        searches: Vec<TrackQuery>,
    }

    /// A library that knows `tracks`, answers a search for the unanalysed with
    /// `unanalysed` (in the order given), and the playlist `friday` with `friday`.
    fn library(
        tracks: Vec<library_ipc_client::TrackInfo>,
        unanalysed: Vec<char>,
        friday: Vec<char>,
    ) -> (FakeServices, Arc<Mutex<Asked>>) {
        let asked = Arc::new(Mutex::new(Asked::default()));
        let log = asked.clone();
        let fake = FakeServices::start(Setup {
            library: Some(Box::new(move |request| {
                let kind = format!("{request:?}");
                let kind = kind.split([' ', '{', '(']).next().unwrap().to_string();
                log.lock().unwrap().kinds.push(kind);
                let by_hash = |hash: &ContentHash| {
                    let wanted = hash.as_str().trim_start_matches("sha256:");
                    tracks
                        .iter()
                        .find(|t| {
                            t.content_hash
                                .as_str()
                                .trim_start_matches("sha256:")
                                .starts_with(wanted)
                        })
                        .cloned()
                };
                match request {
                    LibraryRequest::GetTrack { hash } => match by_hash(&hash) {
                        Some(track) => LibraryResponse::Track(Box::new(track)),
                        None => LibraryResponse::Error(ProtocolError::TrackNotFound {
                            hash: hash.to_string(),
                        }),
                    },
                    LibraryRequest::Search { query } => {
                        log.lock().unwrap().searches.push(query);
                        LibraryResponse::SearchResults(
                            unanalysed
                                .iter()
                                .filter_map(|c| by_hash(&full(*c)))
                                .collect(),
                        )
                    }
                    LibraryRequest::PlaylistEntries { .. } => LibraryResponse::PlaylistEntries(
                        friday
                            .iter()
                            .map(|c| PlaylistEntry::Track {
                                hash: CanonicalHash::try_from(full(*c)).unwrap(),
                            })
                            .collect(),
                    ),
                    other => panic!("unexpected {other:?}"),
                }
            })),
            ..Setup::default()
        });
        (fake, asked)
    }

    fn friday() -> super::ExportSelection {
        let playlists = run_arg::<super::ExportPlaylists>(&["--playlist", "friday"]).unwrap();
        super::ExportSelection::Given {
            source: super::GivenSource::Playlists(playlists.0),
            filter: super::AnalysisFilter::All,
        }
    }

    fn unanalysed_only(selection: super::ExportSelection) -> super::ExportSelection {
        match selection {
            super::ExportSelection::Given { source, .. } => super::ExportSelection::Given {
                source,
                filter: super::AnalysisFilter::Unanalysed,
            },
            other => other,
        }
    }

    fn no_stdin() -> color_eyre::Result<Vec<ContentHash>> {
        panic!("stdin was not to be read")
    }

    fn chosen(selected: super::Selected) -> super::Chosen {
        match selected {
            super::Selected::Tracks(chosen) => chosen,
            super::Selected::Nothing(why) => panic!("tracks expected, got: {why}"),
        }
    }

    fn hashes_of(chosen: &super::Chosen) -> Vec<String> {
        chosen
            .tracks
            .iter()
            .map(|t| t.content_hash.as_str()[7..8].to_string())
            .collect()
    }

    fn only_unanalysed() -> serde_json::Value {
        serde_json::to_value(TrackQuery {
            unanalysed: true,
            ..TrackQuery::default()
        })
        .unwrap()
    }

    #[test]
    fn the_unanalysed_library_is_one_search_for_that_alone_oldest_added_first() {
        let tracks = vec![
            sized('a', 10, "2026-03-01T00:00:00Z"),
            sized('b', 10, "2025-01-01T00:00:00Z"),
            sized('c', 10, "2026-01-01T00:00:00Z"),
        ];
        // The library answers in catalogue order; the export orders by when added.
        let (fake, asked) = library(tracks, vec!['a', 'b', 'c'], vec![]);
        let selected = super::select_tracks(
            &fake.library,
            &super::ExportSelection::UnanalysedLibrary,
            None,
            no_stdin,
        )
        .unwrap();
        let chosen = chosen(selected);
        assert_eq!(hashes_of(&chosen), ["b", "c", "a"]);
        assert!(!chosen.whole, "the library is no playlist");
        let asked = asked.lock().unwrap();
        assert_eq!(asked.kinds, ["Search"]);
        assert_eq!(
            serde_json::to_value(&asked.searches[0]).unwrap(),
            only_unanalysed()
        );
    }

    #[test]
    fn stdin_hashes_short_ones_too_are_reduced_to_the_unanalysed_by_full_hash() {
        let tracks = vec![
            sized('a', 10, "2026-01-01T00:00:00Z"),
            sized('b', 10, "2026-01-01T00:00:00Z"),
            sized('c', 10, "2026-01-01T00:00:00Z"),
        ];
        let (fake, asked) = library(tracks, vec!['b', 'c'], vec![]);
        // `a` and `b` short, `c` full; the order of stdin is kept.
        let piped = vec![
            ContentHash::new("cccccccc"),
            ContentHash::new("aaaaaaaa"),
            ContentHash::new("bbbbbbbb"),
        ];
        let selected = super::select_tracks(
            &fake.library,
            &stdin(super::AnalysisFilter::Unanalysed),
            None,
            || Ok(piped),
        )
        .unwrap();
        let chosen = chosen(selected);
        assert_eq!(hashes_of(&chosen), ["c", "b"]);
        assert!(!chosen.whole, "playlists must not be written");
        let asked = asked.lock().unwrap();
        // What the user named is resolved first; the search comes after, once.
        assert_eq!(
            asked.kinds,
            ["GetTrack", "GetTrack", "GetTrack", "Search"],
            "{:?}",
            asked.kinds
        );
        assert_eq!(
            serde_json::to_value(&asked.searches[0]).unwrap(),
            only_unanalysed()
        );
    }

    #[test]
    fn a_playlist_is_reduced_to_its_unanalysed_tracks_in_its_order() {
        let tracks = ['a', 'b', 'c']
            .map(|c| sized(c, 10, "2026-01-01T00:00:00Z"))
            .to_vec();
        let (fake, asked) = library(tracks, vec!['c', 'a'], vec!['a', 'b', 'c']);
        let chosen = chosen(
            super::select_tracks(&fake.library, &unanalysed_only(friday()), None, no_stdin)
                .unwrap(),
        );
        assert_eq!(hashes_of(&chosen), ["a", "c"]);
        assert!(!chosen.whole);
        let kinds = asked.lock().unwrap().kinds.clone();
        assert_eq!(kinds.first().map(String::as_str), Some("PlaylistEntries"));
        assert_eq!(kinds.last().map(String::as_str), Some("Search"));
    }

    #[test]
    fn without_the_flag_no_search_is_sent_and_the_playlists_are_kept_whole() {
        let tracks = ['a', 'b']
            .map(|c| sized(c, 10, "2026-01-01T00:00:00Z"))
            .to_vec();
        let (fake, asked) = library(tracks, vec![], vec!['a', 'b']);
        let chosen =
            chosen(super::select_tracks(&fake.library, &friday(), None, no_stdin).unwrap());
        assert_eq!(hashes_of(&chosen), ["a", "b"]);
        assert!(chosen.whole);
        assert_eq!(chosen.groups.len(), 1);
        let asked = asked.lock().unwrap();
        assert!(
            !asked.kinds.contains(&"Search".to_string()),
            "{:?}",
            asked.kinds
        );
        assert!(asked.searches.is_empty());
    }

    #[test]
    fn nothing_unanalysed_is_nothing_to_export_not_an_error() {
        let tracks = vec![sized('a', 10, "2026-01-01T00:00:00Z")];
        let (fake, _) = library(tracks.clone(), vec![], vec!['a']);
        let library_wide = super::select_tracks(
            &fake.library,
            &super::ExportSelection::UnanalysedLibrary,
            None,
            no_stdin,
        )
        .unwrap();
        assert!(matches!(
            library_wide,
            super::Selected::Nothing("No unanalysed tracks in the library: nothing to export.")
        ));
        let named = super::select_tracks(&fake.library, &unanalysed_only(friday()), None, no_stdin)
            .unwrap();
        assert!(matches!(
            named,
            super::Selected::Nothing(
                "None of the selected tracks is unanalysed: nothing to export."
            )
        ));
    }

    #[test]
    fn a_node_that_predates_the_filter_is_told_to_be_upgraded() {
        let fake = FakeServices::start(Setup {
            library: Some(Box::new(|request| match request {
                LibraryRequest::Search { .. } => {
                    LibraryResponse::Error(ProtocolError::InvalidRequest {
                        message: "unknown field `unanalysed`".into(),
                    })
                }
                other => panic!("unexpected {other:?}"),
            })),
            ..Setup::default()
        });
        let err = super::select_tracks(
            &fake.library,
            &super::ExportSelection::UnanalysedLibrary,
            None,
            no_stdin,
        )
        .unwrap_err();
        let text = crate::test_support::failure_text::<()>(Err(err));
        assert!(text.contains("upgrade"), "{text}");
    }

    // ── the size cap ─────────────────────────────────────────────────────────────

    #[test]
    fn the_cap_ends_the_selection_at_the_first_track_that_would_pass_it() {
        let tracks = vec![
            sized('a', 10, "2026-01-01T00:00:00Z"),
            sized('b', 40, "2026-01-02T00:00:00Z"),
            sized('c', 5, "2026-01-03T00:00:00Z"),
        ];
        let (kept, taken, left) = super::within_cap(tracks.clone(), Some(ByteSize::from_mb(20)));
        // The small `c` does not slip in behind the big `b`: the order is the order.
        assert_eq!(kept.len(), 1);
        assert_eq!((taken.tracks, taken.bytes), (1, ByteSize::from_mb(10)));
        assert_eq!((left.tracks, left.bytes), (2, ByteSize::from_mb(45)));
        // A size that is reached exactly still fits.
        let (kept, _, left) = super::within_cap(tracks.clone(), Some(ByteSize::from_mb(50)));
        assert_eq!((kept.len(), left.tracks), (2, 1));
        // No cap takes all.
        let (kept, taken, left) = super::within_cap(tracks, None);
        assert_eq!((kept.len(), left.tracks), (3, 0));
        assert_eq!(taken.bytes, ByteSize::from_mb(55));
    }

    #[test]
    fn a_track_of_unknown_size_counts_as_nothing_and_is_said() {
        let unsized_track = library_ipc_client::TrackInfo {
            audio: AudioProperties::default(),
            ..sized('a', 0, "2026-01-01T00:00:00Z")
        };
        let (kept, taken, left) =
            super::within_cap(vec![unsized_track], Some(ByteSize::from_mb(1)));
        assert_eq!((kept.len(), taken.unknown, left.tracks), (1, 1, 0));
        let report = super::cap_report(Some(ByteSize::from_mb(1)), &taken, &left).unwrap();
        assert!(report.contains("unknown size"), "{report}");
    }

    #[test]
    fn the_cap_applies_to_what_the_user_named_in_their_order_and_is_reported() {
        let tracks = vec![
            sized('c', 400, "2026-01-01T00:00:00Z"),
            sized('a', 500, "2025-01-01T00:00:00Z"),
            sized('b', 300, "2025-06-01T00:00:00Z"),
        ];
        let (fake, _) = library(tracks, vec![], vec!['c', 'a', 'b']);
        let chosen = chosen(
            super::select_tracks(
                &fake.library,
                &friday(),
                Some(ByteSize::from_mb(900)),
                no_stdin,
            )
            .unwrap(),
        );
        // The playlist order, not the order added: c (400) and a (500) fit exactly.
        assert_eq!(hashes_of(&chosen), ["c", "a"]);
        assert_eq!(
            (chosen.left.tracks, chosen.left.bytes),
            (1, ByteSize::from_mb(300))
        );
        assert!(
            !chosen.whole,
            "a cut playlist must not overwrite the playlist"
        );
        let report =
            super::cap_report(Some(ByteSize::from_mb(900)), &chosen.taken, &chosen.left).unwrap();
        assert_eq!(
            report,
            "2 tracks (900 MB) exported, 1 tracks (300 MB) left for a later run."
        );
        assert_eq!(super::cap_report(None, &chosen.taken, &chosen.left), None);
    }

    #[test]
    fn a_cap_smaller_than_the_first_track_is_an_error_naming_both() {
        let (fake, _) = library(
            vec![sized('a', 300, "2026-01-01T00:00:00Z")],
            vec!['a'],
            vec![],
        );
        let err = super::select_tracks(
            &fake.library,
            &super::ExportSelection::UnanalysedLibrary,
            Some(ByteSize::from_mb(100)),
            no_stdin,
        )
        .unwrap_err();
        let text = err.to_string();
        assert!(text.contains("300 MB") && text.contains("100 MB"), "{text}");
    }

    // ── playlists in the XML ─────────────────────────────────────────────────────

    #[test]
    fn a_partial_export_sends_no_playlist_updates() {
        let hash = full('a');
        let location = "file://localhost/tmp/export/a.aiff".to_string();
        let hash_to_location =
            rekordbox_roundtrip::build_hash_to_location(&[rekordbox_roundtrip::HashLocation {
                hash: hash.clone(),
                location: location.clone(),
            }]);
        let refreshed: std::collections::HashSet<String> = [location.clone()].into_iter().collect();
        let groups = vec![("friday".to_string(), vec![hash])];
        assert!(super::playlist_updates(&groups, false, &hash_to_location, &refreshed).is_empty());
        let whole = super::playlist_updates(&groups, true, &hash_to_location, &refreshed);
        assert_eq!(whole.len(), 1);
        assert_eq!(whole[0].name, "friday");
        assert_eq!(whole[0].locations, [location]);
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

    // ── the selection of a stick ──────────────────────────────────────────────────

    use super::{OrphanedArg, PlaylistChoice, SkipKind, StickSelectionArgs};
    use rekordbox_import_report::{Kinds, Orphaned, PlaylistId, PlaylistSelection};

    fn selection_args(argv: &[&str]) -> Result<StickSelectionArgs, String> {
        run_arg::<StickSelectionArgs>(argv)
    }

    fn rb_playlist(path: &[&str]) -> rekordbox_xml::RekordboxPlaylist {
        rekordbox_xml::RekordboxPlaylist {
            name: path.last().unwrap().to_string(),
            path: path.iter().map(|p| p.to_string()).collect(),
            track_ids: vec![],
        }
    }

    #[test]
    fn stick_flags_parse_into_the_selection_args() {
        assert_eq!(selection_args(&[]).unwrap(), StickSelectionArgs::default());
        let args = selection_args(&[
            "--only-playlist",
            "Friday",
            "--only-playlist",
            "Sets/Warm",
            "--orphaned",
            "all",
            "--skip",
            "playlists,cues",
            "--skip",
            "energy",
            "--no-audio",
            "--verify",
        ])
        .unwrap();
        assert_eq!(
            args,
            StickSelectionArgs {
                playlists: PlaylistChoice::Only(vec!["Friday".into(), "Sets/Warm".into()]),
                orphaned: Some(OrphanedArg::All),
                skip: [SkipKind::Playlists, SkipKind::Cues, SkipKind::Energy].into(),
                no_audio: true,
                verify: true,
                grids_only: false,
            }
        );
        assert_eq!(
            selection_args(&["--first-playlist", "Warm", "--orphaned", "none"]).unwrap(),
            StickSelectionArgs {
                playlists: PlaylistChoice::First(vec!["Warm".into()]),
                orphaned: Some(OrphanedArg::None),
                ..StickSelectionArgs::default()
            }
        );
    }

    #[test]
    fn only_and_first_playlist_do_not_combine() {
        let both = selection_args(&["--only-playlist", "A", "--first-playlist", "B"]).unwrap_err();
        assert!(
            both.contains("give --only-playlist or --first-playlist, not both"),
            "{both}"
        );
    }

    #[test]
    fn grids_only_is_a_mode_that_reads_no_audio_and_does_not_combine_with_the_kinds() {
        let grids = selection_args(&["--grids-only"]).unwrap();
        assert!(grids.grids_only);
        let selection = grids.selection(&[]).unwrap();
        assert!(selection.mode.is_grids_only());
        // it still picks the tracks by playlist
        let lists = [rb_playlist(&["Friday"])];
        let only = selection_args(&["--grids-only", "--only-playlist", "Friday"])
            .unwrap()
            .selection(&lists)
            .unwrap();
        assert!(only.mode.is_grids_only());
        // and refuses what it does not do: skipping kinds, bringing audio, reading to verify
        for refused in [
            &["--grids-only", "--skip", "cues"][..],
            &["--grids-only", "--no-audio"],
            &["--grids-only", "--verify"],
        ] {
            let error = selection_args(refused).unwrap_err();
            assert!(error.contains("--grids-only reads no audio"), "{error}");
        }
        // without it, nothing of the mode is on
        assert!(!selection_args(&[])
            .unwrap()
            .selection(&[])
            .unwrap()
            .mode
            .is_grids_only());
    }

    #[test]
    fn stick_flags_refuse_words_they_do_not_know() {
        let skip = selection_args(&["--skip", "cues,bpm"]).unwrap_err();
        assert!(skip.contains("`bpm`"), "{skip}");
        assert!(skip.contains("`metadata`"), "the words it knows: {skip}");
        let orphaned = selection_args(&["--orphaned", "some"]).unwrap_err();
        assert!(orphaned.contains("`all`"), "{orphaned}");
    }

    #[test]
    fn the_stick_flags_parse_on_the_command_line() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("PIONEER/rekordbox")).unwrap();
        std::fs::write(dir.path().join(rekordbox_import::stick::EXPORT_PDB), b"pdb").unwrap();
        let root = dir.path().to_str().unwrap();
        assert_eq!(
            parses(&[
                "rekordbox",
                "import",
                root,
                "--only-playlist",
                "Friday",
                "--no-audio"
            ]),
            ["rekordbox", "import"]
        );
        let both = usage_error(&[
            "rekordbox",
            "import",
            "--only-playlist",
            "A",
            "--first-playlist",
            "B",
            root,
        ]);
        assert!(both.contains("not both"), "{both}");
    }

    #[test]
    fn verify_checks_the_probable_tracks_too_and_is_off_unless_given() {
        let playlists = [rb_playlist(&["Friday"])];
        let off = selection_args(&[]).unwrap().selection(&playlists).unwrap();
        assert!(!off.verify_probable);
        let on = selection_args(&["--verify"])
            .unwrap()
            .selection(&playlists)
            .unwrap();
        assert!(on.verify_probable);
    }

    #[test]
    fn names_resolve_to_playlists_and_map_onto_the_selection() {
        let playlists = [
            rb_playlist(&["Friday"]),
            rb_playlist(&["Sets", "Warm"]),
            rb_playlist(&["Old", "Warm"]),
        ];
        let selection =
            selection_args(&["--only-playlist", "Friday", "--only-playlist", "Sets/Warm"])
                .unwrap()
                .selection(&playlists)
                .unwrap();
        assert_eq!(
            selection.playlists,
            PlaylistSelection::Only(vec![
                PlaylistId::new(["Friday"]),
                PlaylistId::new(["Sets", "Warm"])
            ])
        );
        // only chosen playlists: no orphans unless asked for
        assert_eq!(selection.orphaned, Orphaned::None);
        assert_eq!(
            selection.kinds(),
            Kinds {
                audio: true,
                ..Kinds::default()
            }
        );

        let first = selection_args(&[
            "--first-playlist",
            "Friday",
            "--skip",
            "metadata",
            "--no-audio",
        ])
        .unwrap()
        .selection(&playlists)
        .unwrap();
        assert_eq!(
            first.playlists,
            PlaylistSelection::All {
                first: vec![PlaylistId::new(["Friday"])]
            }
        );
        assert_eq!(first.orphaned, Orphaned::All);
        assert_eq!(
            first.kinds(),
            Kinds {
                metadata: false,
                audio: false,
                ..Kinds::default()
            }
        );

        let orphans = selection_args(&["--only-playlist", "Friday", "--orphaned", "all"])
            .unwrap()
            .selection(&playlists)
            .unwrap();
        assert_eq!(orphans.orphaned, Orphaned::All);
    }

    #[test]
    fn a_name_two_playlists_share_is_refused_with_their_full_paths() {
        let playlists = [
            rb_playlist(&["Sets", "Warm"]),
            rb_playlist(&["Old", "Warm"]),
        ];
        let refused = selection_args(&["--only-playlist", "Warm"])
            .unwrap()
            .selection(&playlists)
            .unwrap_err();
        assert_eq!(
            refused.to_string(),
            "'Warm' is the name of 2 playlists (Sets/Warm, Old/Warm): give the full path"
        );
        let unknown = selection_args(&["--first-playlist", "Nope"])
            .unwrap()
            .selection(&playlists)
            .unwrap_err();
        assert_eq!(unknown.to_string(), "no playlist is called 'Nope'");
    }

    #[test]
    fn an_xml_import_refuses_the_flags_of_a_stick() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let path = file.path().to_str().unwrap();
        let args = run_arg::<super::RekordboxImportArgs>(&["--no-audio", path]).unwrap();
        let refused = super::import(args, &crate::test_support::local_ctx()).unwrap_err();
        assert_eq!(refused.code(), 2, "{refused:?}");
    }

    #[test]
    fn a_stick_refuses_playlist_and_a_report_without_dry_run() {
        assert_eq!(super::stick_flags(true, false, true).unwrap_err().code(), 2);
        assert_eq!(
            super::stick_flags(false, true, false).unwrap_err().code(),
            2
        );
        assert!(
            super::stick_flags(false, true, true).is_ok(),
            "the plan writes the report"
        );
        assert!(super::stick_flags(false, false, false).is_ok());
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
            &super::ExportedAudio::of_source(track),
        );
        rekordbox_xml::merge_export(None, vec![built], &[]).to_xml()
    }

    type Surviving = Vec<(
        library_ipc_client::MusicValue,
        library_ipc_client::FactSource,
    )>;

    /// A track a rekordbox stick gave, on a grid whose beats fall between milliseconds (127.33
    /// BPM): its grid and `cues`, each a rekordbox claim, as the projection folds what survives.
    fn rekordbox_track(cues: Vec<library_ipc_client::MusicValue>) -> Surviving {
        use library_ipc_client::{rekordbox_source, BeatGridInfo, Bpm, MusicValue};
        let grid = BeatGridInfo::new(37, Bpm::from_f32(127.33).unwrap(), 4);
        let rekordbox = rekordbox_source("7.0.0");
        std::iter::once(MusicValue::BeatGrid(grid))
            .chain(cues)
            .map(|value| (value, rekordbox.clone()))
            .collect()
    }

    /// The time of beat `k` of [`rekordbox_track`]'s grid.
    fn rekordbox_beat(k: i64) -> u32 {
        let grid = library_ipc_client::BeatGridInfo::new(
            37,
            library_ipc_client::Bpm::from_f32(127.33).unwrap(),
            4,
        );
        u32::try_from(grid.grid().unwrap().beat_ms(k)).unwrap()
    }

    fn claimed_cue(
        position_ms: u32,
        kind: library_ipc_client::CueKind,
        label: Option<&str>,
        index: Option<u8>,
    ) -> library_ipc_client::MusicValue {
        library_ipc_client::MusicValue::MemoryCue {
            position_ms,
            kind,
            label: label.map(str::to_owned),
            index,
        }
    }

    /// What `surviving` exports, folded by the library's one projection: the track, the CDJ
    /// stick's track and the XML.
    fn exports_of(
        surviving: &Surviving,
    ) -> (
        library_ipc_client::TrackInfo,
        pioneer_export::Mapped,
        String,
    ) {
        let hash = format!("sha256:{}", "a".repeat(64));
        let folded = library_projection::fold_track(&hash, surviving);
        let info = library_ipc_client::TrackInfo {
            duration: Some(library_ipc_client::DurationSeconds::new(10)),
            ..library_projection::track_info(&folded, &library_projection::AlbumCovers::default())
        };
        let stick = pioneer_export::map_track(
            &pioneer_export::StickTrack {
                info: info.clone(),
                year: None,
                comment: None,
                genre: None,
                label: None,
                cover: None,
                placed: None,
            },
            &pioneer_export::AiffAudio {
                channels: 2,
                frames: 441_000,
                sample_rate: 44_100,
                depth: 24,
                file_size: 100,
            },
            pioneer_export::Day {
                year: 2026,
                month: 12,
                day: 28,
            },
            pioneer_export::KeyNotation::default(),
        )
        .unwrap();
        let xml = exported_xml(&info);
        (info, stick, xml)
    }

    /// `surviving` with an adoption written as the library writes it, as the user's.
    fn adopted(mut surviving: Surviving) -> Surviving {
        let hash = format!("sha256:{}", "a".repeat(64));
        let folded = library_projection::fold_track(&hash, &surviving);
        let adoption = folded
            .plan_cue_adoption(folded.shown_cues(), chrono::Utc::now())
            .unwrap();
        surviving.extend(
            adoption
                .assert
                .into_iter()
                .map(|value| (value, library_ipc_client::user_fact_source("1"))),
        );
        surviving
    }

    /// #250 C4, Joakim: MDMA's cues are what is exported. An adoption makes rekordbox's cues the
    /// user's and moves none of them, so neither the CDJ stick's track nor the XML changes: the
    /// track before and after it, folded by the library's one projection, exports the same.
    #[test]
    fn an_adoption_changes_neither_the_cdj_nor_the_xml_export() {
        use library_ipc_client::{user_fact_source, CueKind, CueOwner, MusicValue};
        let beat = rekordbox_beat;
        let mut surviving = rekordbox_track(vec![
            claimed_cue(beat(2), CueKind::Hot, None, Some(0)),
            claimed_cue(beat(3) + 37, CueKind::Hot, Some("Drop"), Some(1)),
            claimed_cue(beat(5) - 120, CueKind::Memory, Some("Intro"), None),
            claimed_cue(
                beat(6),
                CueKind::Loop {
                    length_ms: beat(10) - beat(6),
                },
                None,
                None,
            ),
            claimed_cue(beat(12) + 3, CueKind::Loop { length_ms: 730 }, None, None),
        ]);
        // A cue the user set before the adoption: it stays among the cues, wherever it sorts.
        surviving.push((
            MusicValue::CueOnBeat {
                beat: 1,
                kind: CueKind::Memory,
                label: None,
                index: None,
                loop_beats: None,
                offset_ms: 0,
                loop_end_offset_ms: 0,
            },
            user_fact_source("1"),
        ));
        let (imported, stick_before, xml_before) = exports_of(&surviving);
        let (adopted, stick_after, xml_after) = exports_of(&adopted(surviving));
        // The new path ran: the cues are the user's now, all six of them.
        assert_eq!(imported.cue_owner, Some(CueOwner::Imported));
        assert!(matches!(
            adopted.cue_owner,
            Some(CueOwner::Yours { adopted: Some(_) })
        ));
        assert_eq!(adopted.user_cues_on_beat, Some(6));
        assert_eq!(adopted.memory_cues, imported.memory_cues);
        assert_eq!(stick_after.track, stick_before.track);
        assert!(
            !stick_before.track.memory_cues.is_empty() && !stick_before.track.hot_cues.is_empty()
        );
        assert_eq!(xml_after, xml_before);
        assert!(xml_before.contains("Drop"), "{xml_before}");
    }

    /// Two rekordbox copies of a track can claim one hot slot. The CDJ export writes the second
    /// as a memory cue already, and the adoption makes it one: the stick's track is the same.
    #[test]
    fn a_second_cue_of_one_slot_is_adopted_as_the_memory_cue_the_cdj_export_writes() {
        use library_ipc_client::{CueKind, CueOwner};
        let surviving = rekordbox_track(vec![
            claimed_cue(rekordbox_beat(2), CueKind::Hot, None, Some(0)),
            claimed_cue(rekordbox_beat(6), CueKind::Hot, None, Some(0)),
        ]);
        let (imported, stick_before, _) = exports_of(&surviving);
        let (adopted, stick_after, _) = exports_of(&adopted(surviving));
        assert!(matches!(
            adopted.cue_owner,
            Some(CueOwner::Yours { adopted: Some(_) })
        ));
        assert_eq!(imported.memory_cues.len(), 2);
        assert_eq!(adopted.memory_cues[1].kind, CueKind::Memory);
        assert_eq!(stick_after.track, stick_before.track);
        assert_eq!(
            (
                stick_before.track.hot_cues.len(),
                stick_before.track.memory_cues.len()
            ),
            (1, 1)
        );
    }

    /// ADR-005 (amended 2026-11-20): MDMA owns the grid on export.
    #[test]
    fn export_writes_the_stored_grid_as_the_tempo() {
        let hash = format!("sha256:{}", "a".repeat(64));
        let track = library_ipc_client::TrackInfo {
            bpm: library_ipc_client::Bpm::from_u32(128).ok(),
            beat_grid: Some(library_ipc_client::BeatGridInfo::new(
                18,
                library_ipc_client::Bpm::from_u32(128).unwrap(),
                4,
            )),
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
        let built = super::build_rekordbox_track(
            &track,
            std::path::Path::new("/x/a.aiff"),
            "aiff",
            1,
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
                tempo: TempoSet::default().into(),
                rating: 0,
                cues: Default::default(),
                ..Default::default()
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
