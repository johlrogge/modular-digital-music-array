//! `mdma bin`: the one bin (ADR-055). Tracks, playlists and recordings are listed together, and
//! `restore`, `purge` and `empty` work on any of them.
//!
//! Each kind keeps its own protocol: the track bin and the playlist bin are the library's, the
//! recordings' audio is deleted by the node's recordings source (`recording_bin`). This module
//! only lists, resolves an id across the kinds and hands the work to the kind's own code. An id
//! that more than one item starts is refused, with the matches listed; nothing is changed.

use crate::ctx::Ctx;
use crate::library::Yes;
use crate::output::{library_error, unexpected_response};
use crate::playlist::restore_playlist;
use crate::recording_bin::bin_weight;
use crate::recording_set::RecordingIdPrefix;
use crate::recordings::JsonArg;
use crate::source::source_with;
use chrono::{DateTime, Local, TimeZone};
use color_eyre::eyre::eyre;
use color_eyre::Result;
use hicli::{Arg, Choice, Failure};
use library_ipc_client::{
    BinEntry, BinTotals, BinnedTrack, ClientError, LibraryRequest, LibraryResponse, ProtocolError,
    RecordingInfo, RecordingState,
};
use mdma_client::LibraryBackend;
use recordings_protocol::PURGE_TIMEOUT;
use recordings_view::recording_name;
use recordings_view::{plural, short_id};
use source_protocol::Capability;
use std::str::FromStr;
use storage_primitives::ByteSize;

/// What the bin holds
#[derive(Debug, Clone, Copy, PartialEq, Eq, Choice, Arg)]
#[arg(long = "kind", metavar = "KIND")]
pub(crate) enum KindArg {
    /// Tracks, hidden from the library until restored
    Track,
    /// Playlists
    Playlist,
    /// Recordings
    Recording,
}

/// An item of the bin as `mdma bin ls` shows it: the start of a track's hash or a recording's id,
/// or a playlist's bin id (NAME.UNIX-MS)
#[derive(Debug, Clone, PartialEq, Eq, Arg)]
#[arg(positional = "ID")]
pub(crate) struct IdArg(pub BinRef);

/// What an id of the bin is as typed: a hash or id (or the start of one), or a bin id. A
/// leading `sha256:` is dropped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct BinRef(String);

impl FromStr for BinRef {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, String> {
        let text = text.strip_prefix("sha256:").unwrap_or(text);
        let allowed = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-');
        if text.is_empty() || text.len() > 120 || !text.chars().all(allowed) {
            return Err(
                "an id of the bin: the start of a track's hash or a recording's id, or a \
                        playlist's bin id (NAME.UNIX-MS)"
                    .to_string(),
            );
        }
        Ok(BinRef(text.to_string()))
    }
}

/// One item of the bin.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Item {
    Track(BinnedTrack),
    Playlist(BinEntry),
    Recording(RecordingInfo),
}

impl Item {
    fn kind(&self) -> &'static str {
        match self {
            Item::Track(_) => "track",
            Item::Playlist(_) => "playlist",
            Item::Recording(_) => "recording",
        }
    }

    /// The whole id, which resolves this item and nothing else.
    fn full_id(&self) -> String {
        match self {
            Item::Track(t) => t.hash.as_str().to_string(),
            Item::Playlist(p) => p.id.to_string(),
            Item::Recording(r) => r.id.to_string(),
        }
    }

    /// The id as `ls` shows it.
    fn shown_id(&self) -> String {
        match self {
            Item::Track(t) => t
                .hash
                .as_str()
                .strip_prefix("sha256:")
                .unwrap_or(t.hash.as_str())
                .chars()
                .take(12)
                .collect(),
            Item::Playlist(p) => p.id.to_string(),
            Item::Recording(r) => short_id(&r.id.to_string()).to_string(),
        }
    }

    /// What the user calls it.
    fn name(&self) -> String {
        match self {
            Item::Track(t) => match (&t.artist, &t.title) {
                (Some(artist), Some(title)) => format!("{artist} - {title}"),
                (None, Some(title)) => title.clone(),
                (Some(artist), None) => artist.clone(),
                (None, None) => "(untitled)".to_string(),
            },
            Item::Playlist(p) => p.id.name().to_string(),
            Item::Recording(r) => recording_name(r),
        }
    }

    /// Whether `text` is the start of this item's id (a hash or a recording id in any case; a
    /// playlist's bin id as typed).
    fn starts_with(&self, text: &str) -> bool {
        match self {
            Item::Track(t) => {
                let hash = t.hash.as_str();
                let hash = hash.strip_prefix("sha256:").unwrap_or(hash);
                hash.to_ascii_lowercase()
                    .starts_with(&text.to_ascii_lowercase())
            }
            Item::Playlist(p) => p.id.to_string().starts_with(text),
            Item::Recording(r) => r.id.to_string().starts_with(&text.to_ascii_lowercase()),
        }
    }
}

/// Why an id names no single item.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum NotResolved {
    Nothing(String),
    Several(String, Vec<Item>),
}

impl NotResolved {
    /// The refusal as said to the user. `ls` is the command that lists the bin.
    fn text(&self, ls: &str) -> String {
        match self {
            NotResolved::Nothing(text) => {
                format!("nothing in the bin starts with '{text}'; list the bin with: {ls}")
            }
            NotResolved::Several(text, found) => {
                let mut lines = vec![format!(
                    "'{text}' starts {} in the bin; give more of the id. Nothing was changed:",
                    plural(found.len(), "item")
                )];
                for item in found {
                    lines.push(format!(
                        "  {:<9} {}  {}",
                        item.kind(),
                        item.shown_id(),
                        item.name()
                    ));
                }
                lines.join("\n")
            }
        }
    }
}

/// The one item `text` names: an item whose whole id it is, else the only item it starts.
pub(crate) fn resolve<'a>(items: &'a [Item], text: &BinRef) -> Result<&'a Item, NotResolved> {
    let text = text.0.as_str();
    if let Some(exact) = items.iter().find(|item| item.full_id() == text) {
        return Ok(exact);
    }
    let found: Vec<&Item> = items.iter().filter(|item| item.starts_with(text)).collect();
    match found.as_slice() {
        [] => Err(NotResolved::Nothing(text.to_string())),
        [one] => Ok(one),
        several => Err(NotResolved::Several(
            text.to_string(),
            several.iter().map(|item| (*item).clone()).collect(),
        )),
    }
}

/// What the bin holds, kind by kind; a kind that could not be read has its reason instead.
pub(crate) struct Bin {
    tracks: Result<Vec<BinnedTrack>, String>,
    playlists: Result<Vec<BinEntry>, String>,
    /// `Ok(None)`: the recordings layer is not on the node (not installed). That is not a
    /// failure to read: there is nothing to list or to empty.
    recordings: Result<Option<Vec<RecordingInfo>>, String>,
}

/// Why a kind could not be read.
fn unreadable(kind: &str, error: ClientError) -> String {
    format!("{kind}: {}", library_error(error))
}

impl Bin {
    /// Read the kinds `only` names (all, without it); the others are empty.
    pub(crate) fn read(library: &LibraryBackend, only: Option<KindArg>) -> Bin {
        let wants = |kind| only.is_none() || only == Some(kind);
        let tracks = if wants(KindArg::Track) {
            match library.request(&LibraryRequest::TrackBinList) {
                Ok(LibraryResponse::BinnedTracks(rows)) => Ok(rows),
                Ok(LibraryResponse::Error(e)) => {
                    Err(unreadable("tracks", ClientError::Protocol(e)))
                }
                Ok(_) => Err(format!("tracks: {}", unexpected_response("library"))),
                Err(e) => Err(unreadable("tracks", e)),
            }
        } else {
            Ok(Vec::new())
        };
        let playlists = if wants(KindArg::Playlist) {
            match library.request(&LibraryRequest::BinList) {
                Ok(LibraryResponse::BinEntries(entries)) => Ok(entries),
                Ok(LibraryResponse::Error(e)) => {
                    Err(unreadable("playlists", ClientError::Protocol(e)))
                }
                Ok(_) => Err(format!("playlists: {}", unexpected_response("library"))),
                Err(e) => Err(unreadable("playlists", e)),
            }
        } else {
            Ok(Vec::new())
        };
        let recordings = if wants(KindArg::Recording) {
            match library.list_binned_recordings() {
                Ok(recordings) => Ok(Some(recordings)),
                Err(ClientError::Protocol(ProtocolError::LayerAbsent { .. })) => Ok(None),
                Err(e) => Err(unreadable("recordings", e)),
            }
        } else {
            Ok(Some(Vec::new()))
        };
        Bin {
            tracks,
            playlists,
            recordings,
        }
    }

    /// The items, tracks first, then playlists, then recordings, each as its kind listed them.
    pub(crate) fn items(&self) -> Vec<Item> {
        let tracks = self.tracks.iter().flatten().cloned().map(Item::Track);
        let playlists = self.playlists.iter().flatten().cloned().map(Item::Playlist);
        let recordings = self
            .recordings
            .iter()
            .flatten()
            .flatten()
            .cloned()
            .map(Item::Recording);
        tracks.chain(playlists).chain(recordings).collect()
    }

    /// Whether the node has no recordings layer (said as "not installed", never as a failure).
    pub(crate) fn recordings_not_installed(&self) -> bool {
        matches!(self.recordings, Ok(None))
    }

    /// The kinds that could not be read, each with its reason.
    pub(crate) fn problems(&self) -> Vec<&str> {
        [
            self.tracks.as_ref().err(),
            self.playlists.as_ref().err(),
            self.recordings.as_ref().err(),
        ]
        .into_iter()
        .flatten()
        .map(String::as_str)
        .collect()
    }
}

/// A binned time as the lines show it.
fn time_text<Tz: TimeZone>(rfc3339: &str, tz: &Tz) -> String
where
    Tz::Offset: std::fmt::Display,
{
    DateTime::parse_from_rfc3339(rfc3339)
        .map(|at| at.with_timezone(tz).format("%Y-%m-%d %H:%M").to_string())
        .unwrap_or_else(|_| "-".to_string())
}

/// One line of `ls`: kind, id, when, what it holds, name. Plain text, two spaces apart after the
/// kind, so that `cut -d' ' -f1` gives the kind and the second column the id.
pub(crate) fn line<Tz: TimeZone>(item: &Item, tz: &Tz) -> String
where
    Tz::Offset: std::fmt::Display,
{
    let (when, detail) = match item {
        Item::Track(t) => (
            time_text(&t.binned_at, tz),
            format!(
                "{}, {}",
                ByteSize::new(t.bytes),
                plural(t.playlist_refs, "playlist line")
            ),
        ),
        Item::Playlist(p) => {
            let at = DateTime::<chrono::Utc>::from(p.id.binned_at()).with_timezone(tz);
            (
                at.format("%Y-%m-%d %H:%M").to_string(),
                plural(p.entry_count, "track"),
            )
        }
        Item::Recording(r) => (
            "-".to_string(),
            match r.state {
                RecordingState::Purged => "audio purged".to_string(),
                _ => plural(r.parts.len(), "part"),
            },
        ),
    };
    format!(
        "{:<9} {}  {}  {}  {}",
        item.kind(),
        item.shown_id(),
        when,
        detail,
        item.name()
    )
}

/// The items as `--json`: one object each, with its `kind`.
pub(crate) fn json_of(items: &[Item]) -> serde_json::Value {
    let values = items.iter().map(|item| match item {
        Item::Track(t) => {
            let mut value = serde_json::to_value(t).expect("a row has a JSON form");
            value["kind"] = "track".into();
            value["id"] = t.hash.as_str().into();
            value
        }
        Item::Playlist(p) => serde_json::json!({
            "kind": "playlist",
            "id": p.id.to_string(),
            "name": p.id.name().as_str(),
            "binned_at_ms": p.id.binned_at_ms(),
            "entry_count": p.entry_count,
        }),
        Item::Recording(r) => serde_json::json!({
            "kind": "recording",
            "id": r.id.to_string(),
            "name": recording_name(r),
            "state": r.state,
        }),
    });
    serde_json::Value::Array(values.collect())
}

/// What a track purge freed, in a sentence.
pub(crate) fn totals_text(totals: &BinTotals) -> String {
    let kept = match totals.kept_shared {
        0 => String::new(),
        n => format!("; {n} kept because another track uses them"),
    };
    format!(
        "freed {}: {}{kept}",
        totals.freed,
        plural(totals.deleted, "file")
    )
}

/// What the bin holds, in numbers, for the question `empty` asks.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Weights {
    pub tracks: (usize, ByteSize),
    pub playlists: usize,
    /// `None` when the recordings could not be read (not installed).
    pub recordings: Option<(usize, ByteSize)>,
    /// Copies of merged duplicates the archive keeps; an `empty` does not touch them.
    pub archived: usize,
}

impl Weights {
    pub(crate) fn nothing_to_delete(&self) -> bool {
        self.tracks.0 == 0 && self.playlists == 0 && self.recordings.is_none_or(|(n, _)| n == 0)
    }

    /// The confirmation text of `empty`: what goes for good, and what stays.
    pub(crate) fn question(&self, add_yes: &str) -> String {
        let recordings = match self.recordings {
            Some((n, size)) => format!("{} ({size})", plural(n, "recording")),
            None => "recordings: not installed".to_string(),
        };
        let kept = match self.archived {
            0 => String::new(),
            1 => " 1 archived duplicate copy is kept.".to_string(),
            n => format!(" {n} archived duplicate copies are kept."),
        };
        format!(
            "Empty the bin? Deletes for good: {} ({}), {}, {recordings}. This cannot be undone.{kept} Add --yes to do it (`{add_yes}`).",
            plural(self.tracks.0, "track"),
            self.tracks.1,
            plural(self.playlists, "playlist"),
        )
    }
}

fn weights(library: &LibraryBackend, bin: &Bin) -> Weights {
    let tracks = bin.tracks.as_ref().map(Vec::as_slice).unwrap_or_default();
    let recordings = bin
        .recordings
        .as_ref()
        .ok()
        .and_then(Option::as_ref)
        .map(|binned| {
            let mut all = binned.clone();
            // the takes an active recording holds stay: they are not freed
            all.extend(library.list_recordings().unwrap_or_default());
            bin_weight(&all)
        });
    let archived = match library.request(&LibraryRequest::ArchiveList) {
        Ok(LibraryResponse::ArchiveListing(listing)) => listing.entries.len(),
        _ => 0,
    };
    Weights {
        tracks: (
            tracks.len(),
            ByteSize::new(tracks.iter().map(|t| t.bytes).sum()),
        ),
        playlists: bin.playlists.as_ref().map_or(0, Vec::len),
        recordings,
        archived,
    }
}

/// The failure of a track bin request, in words that say what to do.
fn track_failure(error: ClientError, ctx_command: &dyn Fn(&str) -> String) -> color_eyre::Report {
    match error {
        ClientError::Protocol(ProtocolError::TrackNotBinned { hash }) => eyre!(
            "{hash} is not in the bin; list the bin with: {}",
            ctx_command("bin ls")
        ),
        ClientError::Protocol(ProtocolError::BinBusy) => eyre!(
            "the track bin is busy (a merge or another purge is running); try again in a moment"
        ),
        ClientError::Protocol(ProtocolError::TrackPurgeFailed {
            hash,
            done,
            message,
        }) => eyre!(
            "purging {hash} stopped: {message} (already {}); run it again to finish",
            totals_text(&done)
        ),
        other => library_error(other),
    }
}

fn track_answer<T>(
    reply: Result<LibraryResponse, ClientError>,
    accept: impl FnOnce(LibraryResponse) -> Option<T>,
    command: &dyn Fn(&str) -> String,
) -> Result<T> {
    match reply {
        Ok(LibraryResponse::Error(e)) => Err(track_failure(ClientError::Protocol(e), command)),
        Ok(response) => accept(response).ok_or_else(|| unexpected_response("library")),
        Err(e) => Err(track_failure(e, command)),
    }
}

/// Take the item out of the bin, as its kind does it; the line to say.
fn restore_item(
    library: &LibraryBackend,
    command: &dyn Fn(&str) -> String,
    item: &Item,
    recordings: &dyn Fn(&Item) -> Result<String>,
) -> Result<String> {
    match item {
        Item::Track(t) => {
            track_answer(
                library.request(&LibraryRequest::TrackRestore {
                    hash: t.hash.clone(),
                }),
                |r| matches!(r, LibraryResponse::TrackRestored).then_some(()),
                command,
            )?;
            Ok(format!("Restored track {}", item.name()))
        }
        Item::Playlist(p) => {
            let name = restore_playlist(library, p.id.clone(), None, &command("playlist bin"))?;
            Ok(format!("Restored playlist '{name}'"))
        }
        Item::Recording(_) => recordings(item),
    }
}

/// Delete the item for good, as its kind does it; the line to say.
fn purge_item(
    library: &LibraryBackend,
    command: &dyn Fn(&str) -> String,
    item: &Item,
    recordings: &dyn Fn(&Item) -> Result<String>,
) -> Result<String> {
    match item {
        Item::Track(t) => {
            let totals = track_answer(
                library.request(&LibraryRequest::TrackPurge {
                    hash: t.hash.clone(),
                }),
                |r| match r {
                    LibraryResponse::TrackPurged { totals } => Some(totals),
                    _ => None,
                },
                command,
            )?;
            Ok(format!(
                "Deleted the audio of {} for good ({})",
                item.name(),
                totals_text(&totals)
            ))
        }
        Item::Playlist(p) => {
            match library.request(&LibraryRequest::BinPurge { id: p.id.clone() }) {
                Ok(LibraryResponse::Pong) => Ok(format!("Purged '{}'", p.id)),
                Ok(LibraryResponse::Error(e)) => Err(library_error(ClientError::Protocol(e))),
                Ok(_) => Err(unexpected_response("library")),
                Err(e) => Err(library_error(e)),
            }
        }
        Item::Recording(_) => recordings(item),
    }
}

/// The recordings' side of the bin for `restore` and `purge`: the same commands as `mdma
/// recordings`, which find the source on the node. A node without one says "not installed".
fn recordings_side(
    ctx: &Ctx,
    item: &Item,
    act: fn(&Ctx, &RecordingIdPrefix) -> Result<()>,
) -> Result<String> {
    let Item::Recording(recording) = item else {
        return Err(eyre!("not a recording"));
    };
    if let Err(e) = source_with(ctx, Capability::Recordings, Some(PURGE_TIMEOUT)) {
        return Err(not_installed_or(e));
    }
    let prefix: RecordingIdPrefix = recording.id.to_string().parse().map_err(|e| eyre!("{e}"))?;
    act(ctx, &prefix)?;
    Ok(String::new())
}

/// "recordings: not installed" for a node with no recordings source; any other failure as it is.
fn not_installed_or(error: color_eyre::Report) -> color_eyre::Report {
    if error
        .downcast_ref::<crate::source::NoSourceWithCapability>()
        .is_some()
    {
        eyre!("recordings: not installed (this node has no recordings source)")
    } else {
        error
    }
}

/// The items of the bin, read for a command that needs to resolve an id.
fn read_all(library: &LibraryBackend) -> Result<Vec<Item>> {
    let bin = Bin::read(library, None);
    for problem in bin.problems() {
        eprintln!("{problem}");
    }
    Ok(bin.items())
}

/// List the bin: tracks, playlists and recordings together
///
/// One line per item: kind, id, when it was binned, what it holds, name. The id is what
/// `restore` and `purge` take (the start of it will do). A kind that cannot be read says why on
/// stderr and the rest is still listed.
///
/// # Examples
///
/// ```sh
/// mdma bin ls
/// mdma bin ls --kind track
/// mdma bin ls --json
/// ```
#[hicli::command]
pub(crate) fn ls(kind: Option<KindArg>, json: JsonArg, ctx: &Ctx) -> Result<()> {
    let library = ctx.node().library()?;
    let bin = Bin::read(&library, kind);
    if kind.is_some() {
        if let Some(problem) = bin.problems().first() {
            return Err(eyre!("{problem}"));
        }
        if kind == Some(KindArg::Recording) && bin.recordings_not_installed() {
            return Err(eyre!("recordings: not installed"));
        }
    }
    for problem in bin.problems() {
        eprintln!("{problem}");
    }
    let items = bin.items();
    if json.0 {
        println!("{}", serde_json::to_string_pretty(&json_of(&items))?);
        return Ok(());
    }
    if items.is_empty() {
        eprintln!("The bin is empty");
    }
    for item in &items {
        println!("{}", line(item, &Local));
    }
    Ok(())
}

/// Take an item out of the bin
///
/// A track comes back to the library, a playlist under its old name (use `playlist bin
/// restore --as` for another), a recording to the list. A track whose audio was purged cannot
/// come back this way: upload or import the same file again (that restores it). The original of
/// a converted track (an AIFF) does not restore it yet.
///
/// # Examples
///
/// ```sh
/// mdma bin restore 3fa9c1
/// mdma bin restore friday.1763470000123
/// ```
#[hicli::command]
pub(crate) fn restore(id: IdArg, ctx: &Ctx) -> Result<()> {
    let library = ctx.node().library()?;
    let items = read_all(&library)?;
    let item = resolve(&items, &id.0).map_err(|e| eyre!("{}", e.text(&ctx.command("bin ls"))))?;
    let command = |rest: &str| ctx.command(rest);
    let said = restore_item(&library, &command, item, &|item| {
        recordings_side(ctx, item, crate::recording_bin::restore)
    })?;
    if !said.is_empty() {
        println!("{said}");
    }
    Ok(())
}

/// Delete an item of the bin for good
///
/// A track's audio is deleted and its facts (plays, cues, energy) are kept, so it stays known
/// and is not downloaded again. A playlist or a recording's audio is deleted outright. This
/// cannot be undone.
///
/// # Examples
///
/// ```sh
/// mdma bin purge 3fa9c1
/// ```
#[hicli::command]
pub(crate) fn purge(id: IdArg, ctx: &Ctx) -> Result<()> {
    let library = ctx.node().library()?;
    let items = read_all(&library)?;
    let item = resolve(&items, &id.0).map_err(|e| eyre!("{}", e.text(&ctx.command("bin ls"))))?;
    let command = |rest: &str| ctx.command(rest);
    let said = purge_item(&library, &command, item, &|item| {
        recordings_side(ctx, item, crate::recording_bin::purge)
    })?;
    if !said.is_empty() {
        println!("{said}");
    }
    Ok(())
}

/// Empty the bin for good, every kind
///
/// Needs `--yes`: it deletes the audio of every binned track and recording and every binned
/// playlist, and this cannot be undone. Without `--yes` it says what would go and asks the node
/// for nothing.
///
/// # Arguments
///
/// * `yes` - Confirm: everything in the bin is deleted for good
#[hicli::command]
pub(crate) fn empty(yes: Yes, ctx: &Ctx) -> hicli::Outcome {
    let library = ctx.node().library()?;
    let command = |rest: &str| ctx.command(rest);
    let lines = empty_with(&library, &command, yes, &|| {
        let (name, source) = source_with(ctx, Capability::Recordings, Some(PURGE_TIMEOUT))
            .map_err(not_installed_or)?;
        crate::recording_bin::empty_with(&library, &source, &name, &command, Yes(true))
            .map_err(|f| eyre!("{}", f.message()))
    })?;
    for line in lines {
        println!("{line}");
    }
    Ok(())
}

/// Empty every kind, if `yes`; the lines to say. Without `yes` it is a usage failure that says
/// what would be deleted, and nothing is asked of the node. `recordings` empties the recordings
/// (it is only called when there are some).
pub(crate) fn empty_with(
    library: &LibraryBackend,
    command: &dyn Fn(&str) -> String,
    yes: Yes,
    recordings: &dyn Fn() -> Result<String>,
) -> Result<Vec<String>, Failure> {
    let bin = Bin::read(library, None);
    // A kind that could not be listed is not emptied blindly: say so and delete nothing. (A
    // purge cut short is finished by the node's start-up sweep or by purging that track again;
    // `empty` asks only for what the bin lists.)
    if !bin.problems().is_empty() {
        return Err(Failure::runtime(format!(
            "{}. Nothing was deleted; the bin cannot be emptied until every kind can be listed",
            bin.problems().join("; ")
        )));
    }
    let weights = weights(library, &bin);
    if weights.nothing_to_delete() {
        return Ok(vec!["The bin is empty; nothing to delete".to_string()]);
    }
    if !yes.0 {
        return Err(Failure::usage(
            weights.question(&command("bin empty --yes")),
        ));
    }
    let mut lines = Vec::new();
    if weights.tracks.0 > 0 {
        let (tracks, totals) = track_answer(
            library.request(&LibraryRequest::TrackBinEmpty),
            |r| match r {
                LibraryResponse::TrackBinEmptied { tracks, totals } => Some((tracks, totals)),
                _ => None,
            },
            command,
        )?;
        lines.push(format!(
            "Deleted the audio of {} for good ({})",
            plural(tracks, "track"),
            totals_text(&totals)
        ));
    }
    if weights.playlists > 0 {
        match library.request(&LibraryRequest::BinEmpty) {
            Ok(LibraryResponse::Pong) => lines.push(format!(
                "Purged {}",
                plural(weights.playlists, "binned playlist")
            )),
            Ok(LibraryResponse::Error(e)) => {
                return Err(library_error(ClientError::Protocol(e)).into())
            }
            Ok(_) => return Err(unexpected_response("library").into()),
            Err(e) => return Err(library_error(e).into()),
        }
    }
    if weights.recordings.is_some_and(|(n, _)| n > 0) {
        lines.push(recordings()?);
    }
    Ok(lines)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ctx::node_command;
    use crate::test_support::{
        failure_text, help, parses, run_arg, usage_error, FakeServices, Setup,
    };
    use chrono::Utc;
    use library_ipc_client::ContentHash;
    use pretty_assertions::assert_eq;
    use std::sync::{Arc, Mutex};

    fn hash(c: char) -> ContentHash {
        ContentHash::new(format!("sha256:{}", c.to_string().repeat(64)))
    }

    fn track(c: char, artist: &str, title: &str, bytes: u64) -> BinnedTrack {
        BinnedTrack {
            hash: hash(c),
            artist: Some(artist.into()),
            title: Some(title.into()),
            binned_at: "2025-11-18T12:46:40+00:00".into(),
            bytes,
            playlist_refs: 2,
        }
    }

    fn playlist(id: &str, entry_count: usize) -> BinEntry {
        BinEntry {
            id: id.parse().unwrap(),
            entry_count,
        }
    }

    fn items() -> Vec<Item> {
        vec![
            Item::Track(track('a', "Artist", "One", 1_000_000)),
            Item::Track(track('b', "Artist", "Two", 2_000_000)),
            Item::Playlist(playlist("friday.1763470000123", 3)),
        ]
    }

    fn id(text: &str) -> BinRef {
        text.parse().unwrap()
    }

    fn command(rest: &str) -> String {
        node_command(None, rest)
    }

    // ---- the command line ----------------------------------------------------------

    #[test]
    fn the_commands_parse() {
        assert_eq!(parses(&["bin", "ls"]), ["bin", "ls"]);
        assert_eq!(
            parses(&["bin", "ls", "--kind", "track", "--json"]),
            ["bin", "ls"]
        );
        assert_eq!(parses(&["bin", "restore", "3fa9c1"]), ["bin", "restore"]);
        assert_eq!(parses(&["bin", "purge", "friday.42"]), ["bin", "purge"]);
        assert_eq!(parses(&["bin", "empty", "--yes"]), ["bin", "empty"]);
        assert_eq!(parses(&["bin", "empty"]), ["bin", "empty"]);
    }

    #[test]
    fn a_kind_is_one_of_three_and_an_id_is_needed() {
        for kind in ["track", "playlist", "recording"] {
            parses(&["bin", "ls", "--kind", kind]);
        }
        let text = usage_error(&["bin", "ls", "--kind", "song"]);
        assert!(
            text.contains("track") && text.contains("playlist"),
            "{text}"
        );
        usage_error(&["bin", "restore"]);
        usage_error(&["bin", "purge"]);
        let text = usage_error(&["bin", "restore", "a/b"]);
        assert!(text.contains("an id of the bin"), "{text}");
    }

    #[test]
    fn an_id_drops_a_sha256_prefix_and_keeps_the_rest_as_typed() {
        assert_eq!(run_arg::<IdArg>(&["sha256:3FA9"]), Ok(IdArg(id("3FA9"))));
        assert_eq!(run_arg::<IdArg>(&["friday.42"]), Ok(IdArg(id("friday.42"))));
    }

    #[test]
    fn the_help_lists_the_commands_and_empty_asks_for_yes() {
        let text = help(&["bin", "--help"]);
        for word in ["ls", "restore", "purge", "empty"] {
            assert!(text.contains(word), "{word}: {text}");
        }
        let words = |t: String| t.split_whitespace().collect::<Vec<_>>().join(" ");
        let text = words(help(&["bin", "empty", "--help"]));
        assert!(text.contains("--yes"), "{text}");
        assert!(text.contains("cannot be undone"), "{text}");
    }

    // ---- resolving an id across the kinds --------------------------------------------

    #[test]
    fn an_id_resolves_by_the_start_of_a_hash_or_a_playlists_bin_id() {
        let items = items();
        assert_eq!(resolve(&items, &id("aaaa")).unwrap(), &items[0]);
        assert_eq!(resolve(&items, &id("BBBB")).unwrap(), &items[1]);
        assert_eq!(resolve(&items, &id("fri")).unwrap(), &items[2]);
        assert_eq!(
            resolve(&items, &id("friday.1763470000123")).unwrap(),
            &items[2]
        );
        let whole = hash('a').as_str().to_string();
        assert_eq!(resolve(&items, &id(&whole)).unwrap(), &items[0]);
    }

    #[test]
    fn an_id_that_names_nothing_is_refused_with_the_way_to_list() {
        let items = items();
        let not = resolve(&items, &id("ffff")).unwrap_err();
        assert_eq!(
            not.text("mdma bin ls"),
            "nothing in the bin starts with 'ffff'; list the bin with: mdma bin ls"
        );
    }

    #[test]
    fn an_ambiguous_id_is_refused_and_the_matches_are_listed() {
        let mut items = items();
        // a track (hash aaaa...) and a playlist (bin id a.5) that both start with "a"
        items.push(Item::Playlist(playlist("a.5", 0)));
        let not = resolve(&items, &id("a")).unwrap_err();
        let text = not.text("mdma bin ls");
        assert!(text.starts_with("'a' starts 2 items in the bin"), "{text}");
        assert!(text.contains("track"), "{text}");
        assert!(text.contains("playlist  a.5"), "{text}");
        assert!(text.contains("aaaaaaaaaaaa  Artist - One"), "{text}");
    }

    #[test]
    fn a_whole_id_wins_over_longer_ids_that_start_with_it() {
        let items = vec![
            Item::Playlist(playlist("a.5", 0)),
            Item::Playlist(playlist("a.50", 0)),
        ];
        assert_eq!(resolve(&items, &id("a.5")).unwrap(), &items[0]);
    }

    // ---- ls --------------------------------------------------------------------------

    #[test]
    fn a_line_is_kind_id_when_what_it_holds_and_name_in_plain_text() {
        let items = items();
        assert_eq!(
            line(&items[0], &Utc),
            "track     aaaaaaaaaaaa  2025-11-18 12:46  1 MB, 2 playlist lines  Artist - One"
        );
        // 1763470000123 ms is 2025-11-18 12:46:40 UTC.
        assert_eq!(
            line(&items[2], &Utc),
            "playlist  friday.1763470000123  2025-11-18 12:46  3 tracks  friday"
        );
        assert!(!line(&items[0], &Utc).contains('\x1b'));
    }

    #[test]
    fn json_has_a_kind_and_an_id_per_item() {
        let value = json_of(&items());
        let all = value.as_array().unwrap();
        assert_eq!(all.len(), 3);
        assert_eq!(all[0]["kind"], "track");
        assert_eq!(all[0]["id"], hash('a').as_str());
        assert_eq!(all[0]["bytes"], 1_000_000);
        assert_eq!(all[2]["kind"], "playlist");
        assert_eq!(all[2]["id"], "friday.1763470000123");
    }

    // ---- against a scripted library --------------------------------------------------

    /// A library that answers the track bin, the playlist bin and the archive, and logs what it
    /// was asked.
    fn library(
        tracks: Vec<BinnedTrack>,
        archived: usize,
    ) -> (FakeServices, Arc<Mutex<Vec<String>>>) {
        let asked = Arc::new(Mutex::new(Vec::new()));
        let log = asked.clone();
        let services = FakeServices::start(Setup {
            library: Some(Box::new(move |request| {
                log.lock().unwrap().push(format!("{request:?}"));
                match request {
                    LibraryRequest::TrackBinList => LibraryResponse::BinnedTracks(tracks.clone()),
                    LibraryRequest::BinList => LibraryResponse::BinEntries(vec![
                        playlist("friday.1763470000123", 3),
                        playlist("old.1763470000000", 0),
                    ]),
                    LibraryRequest::ListBinnedRecordings => {
                        LibraryResponse::Recordings { recordings: vec![] }
                    }
                    LibraryRequest::ListRecordings => {
                        LibraryResponse::Recordings { recordings: vec![] }
                    }
                    LibraryRequest::ArchiveList => {
                        LibraryResponse::ArchiveListing(library_ipc_client::ArchiveListing {
                            entries: (0..archived)
                                .map(|n| library_ipc_client::ArchiveEntry {
                                    path: format!("blobs/{n}"),
                                    hash: format!("sha256:{n}"),
                                    size_bytes: 1,
                                    archived_at: None,
                                })
                                .collect(),
                            total_bytes: archived as u64,
                        })
                    }
                    LibraryRequest::TrackBinEmpty => LibraryResponse::TrackBinEmptied {
                        tracks: 2,
                        totals: BinTotals {
                            freed: ByteSize::new(3_000_000),
                            deleted: 2,
                            kept_shared: 0,
                        },
                    },
                    LibraryRequest::BinEmpty => LibraryResponse::Pong,
                    LibraryRequest::TrackPurge { .. } => LibraryResponse::TrackPurged {
                        totals: BinTotals {
                            freed: ByteSize::new(1_000_000),
                            deleted: 1,
                            kept_shared: 0,
                        },
                    },
                    LibraryRequest::TrackRestore { .. } => LibraryResponse::TrackRestored,
                    LibraryRequest::BinPurge { .. } => LibraryResponse::Pong,
                    LibraryRequest::PlaylistRestore { id, .. } => {
                        LibraryResponse::PlaylistRestored {
                            name: id.name().clone(),
                        }
                    }
                    other => panic!("unexpected {other:?}"),
                }
            })),
            ..Setup::default()
        });
        (services, asked)
    }

    fn two_tracks() -> Vec<BinnedTrack> {
        vec![
            track('a', "Artist", "One", 1_000_000),
            track('b', "Artist", "Two", 2_000_000),
        ]
    }

    fn no_recordings() -> Result<String> {
        panic!("the recordings were not to be asked")
    }

    #[test]
    fn the_bin_lists_every_kind_tracks_first() {
        let (fake, _) = library(two_tracks(), 0);
        let bin = Bin::read(&fake.library, None);
        assert!(bin.problems().is_empty());
        let kinds: Vec<_> = bin.items().iter().map(|i| i.kind()).collect();
        assert_eq!(kinds, ["track", "track", "playlist", "playlist"]);
        let only = Bin::read(&fake.library, Some(KindArg::Playlist));
        let kinds: Vec<_> = only.items().iter().map(|i| i.kind()).collect();
        assert_eq!(kinds, ["playlist", "playlist"]);
    }

    #[test]
    fn a_kind_the_node_cannot_answer_says_why_and_the_rest_is_still_listed() {
        let fake = FakeServices::start(Setup {
            library: Some(Box::new(|request| match request {
                LibraryRequest::TrackBinList => {
                    LibraryResponse::Error(ProtocolError::InvalidRequest {
                        message: "unknown variant `TrackBinList`".into(),
                    })
                }
                LibraryRequest::BinList => LibraryResponse::BinEntries(vec![]),
                LibraryRequest::ListBinnedRecordings => {
                    LibraryResponse::Error(ProtocolError::LayerAbsent {
                        layer: library_ipc_client::LayerName::Recordings,
                    })
                }
                other => panic!("unexpected {other:?}"),
            })),
            ..Setup::default()
        });
        let bin = Bin::read(&fake.library, None);
        let problems = bin.problems();
        // "not installed" is no failure to read: only the tracks are a problem
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(problems[0].starts_with("tracks: "), "{problems:?}");
        assert!(problems[0].contains("upgrade"), "{problems:?}");
        assert!(bin.recordings_not_installed());
    }

    #[test]
    fn a_node_without_a_recordings_layer_still_empties_tracks_and_playlists() {
        let asked = Arc::new(Mutex::new(Vec::new()));
        let log = asked.clone();
        let fake = FakeServices::start(Setup {
            library: Some(Box::new(move |request| {
                log.lock().unwrap().push(format!("{request:?}"));
                match request {
                    LibraryRequest::TrackBinList => {
                        LibraryResponse::BinnedTracks(vec![track('a', "A", "One", 1_000_000)])
                    }
                    LibraryRequest::BinList => {
                        LibraryResponse::BinEntries(vec![playlist("friday.1763470000123", 3)])
                    }
                    LibraryRequest::ListBinnedRecordings | LibraryRequest::ListRecordings => {
                        LibraryResponse::Error(ProtocolError::LayerAbsent {
                            layer: library_ipc_client::LayerName::Recordings,
                        })
                    }
                    LibraryRequest::ArchiveList => {
                        LibraryResponse::ArchiveListing(Default::default())
                    }
                    LibraryRequest::TrackBinEmpty => LibraryResponse::TrackBinEmptied {
                        tracks: 1,
                        totals: BinTotals {
                            freed: ByteSize::new(1_000_000),
                            deleted: 1,
                            kept_shared: 0,
                        },
                    },
                    LibraryRequest::BinEmpty => LibraryResponse::Pong,
                    other => panic!("unexpected {other:?}"),
                }
            })),
            ..Setup::default()
        });
        let lines = empty_with(&fake.library, &command, Yes(true), &no_recordings).unwrap();
        assert_eq!(lines.len(), 2, "{lines:?}");
        {
            let asked = asked.lock().unwrap();
            assert!(asked.iter().any(|r| r.starts_with("TrackBinEmpty")));
            assert!(asked.iter().any(|r| r == "BinEmpty"));
        }
        // and without --yes the question says the recordings are not installed
        let failure = empty_with(&fake.library, &command, Yes(false), &no_recordings).unwrap_err();
        assert!(
            failure.message().contains("recordings: not installed"),
            "{}",
            failure.message()
        );
    }

    #[test]
    fn restore_and_purge_ask_the_kinds_own_request() {
        let (fake, asked) = library(two_tracks(), 0);
        let items = Bin::read(&fake.library, None).items();
        let said = restore_item(&fake.library, &command, &items[0], &|_| unreachable!()).unwrap();
        assert_eq!(said, "Restored track Artist - One");
        let said = purge_item(&fake.library, &command, &items[1], &|_| unreachable!()).unwrap();
        assert_eq!(
            said,
            "Deleted the audio of Artist - Two for good (freed 1 MB: 1 file)"
        );
        let said = purge_item(&fake.library, &command, &items[2], &|_| unreachable!()).unwrap();
        assert_eq!(said, "Purged 'friday.1763470000123'");
        let said = restore_item(&fake.library, &command, &items[3], &|_| unreachable!()).unwrap();
        assert_eq!(said, "Restored playlist 'old'");
        let asked = asked.lock().unwrap();
        assert!(asked.iter().any(|r| r.starts_with("TrackRestore")));
        assert!(asked.iter().any(|r| r.starts_with("TrackPurge")));
        assert!(asked.iter().any(|r| r.starts_with("BinPurge")));
        assert!(asked.iter().any(|r| r.starts_with("PlaylistRestore")));
    }

    #[test]
    fn a_recording_goes_to_the_recordings_side() {
        let (fake, _) = library(vec![], 0);
        let rec: RecordingInfo = serde_json::from_value(serde_json::json!({
            "id": "10000000-0000-4000-8000-000000000000",
            "recorded": null,
            "origin": {
                "device": "5b1ce000-0000-4000-8000-000020261201",
                "device_name": "DR-40X", "profile": "dr-40x", "continuation_missing": false
            },
            "parts": [], "duration_ms": null, "continuation_missing": false,
            "metadata": {}, "state": "binned",
        }))
        .unwrap();
        let said = purge_item(&fake.library, &command, &Item::Recording(rec), &|item| {
            Ok(format!("recordings did {}", item.kind()))
        });
        assert_eq!(said.unwrap(), "recordings did recording");
    }

    #[test]
    fn the_nodes_refusals_say_what_to_do() {
        let fake = FakeServices::start(Setup {
            library: Some(Box::new(|request| match request {
                LibraryRequest::TrackPurge { hash } => {
                    LibraryResponse::Error(ProtocolError::TrackNotBinned {
                        hash: hash.as_str().into(),
                    })
                }
                LibraryRequest::TrackRestore { hash } => {
                    LibraryResponse::Error(ProtocolError::TrackPurged {
                        hash: hash.as_str().into(),
                    })
                }
                other => panic!("unexpected {other:?}"),
            })),
            ..Setup::default()
        });
        let item = Item::Track(track('a', "A", "T", 1));
        let text = failure_text(purge_item(
            &fake.library,
            &command,
            &item,
            &|_| unreachable!(),
        ));
        assert!(
            text.contains("is not in the bin; list the bin with: mdma bin ls"),
            "{text}"
        );
        let text = failure_text(restore_item(
            &fake.library,
            &command,
            &item,
            &|_| unreachable!(),
        ));
        assert!(
            text.contains("its audio was purged; upload or import the same file again"),
            "{text}"
        );
    }

    // ---- empty ----------------------------------------------------------------------

    #[test]
    fn empty_without_yes_says_what_would_go_and_asks_for_nothing() {
        let (fake, asked) = library(two_tracks(), 0);
        let failure = empty_with(&fake.library, &command, Yes(false), &no_recordings).unwrap_err();
        assert_eq!(failure.code(), 2, "a usage error");
        assert_eq!(
            failure.message(),
            "Empty the bin? Deletes for good: 2 tracks (3 MB), 2 playlists, 0 recordings (0 bytes). This cannot be undone. Add --yes to do it (`mdma bin empty --yes`)."
        );
        let asked = asked.lock().unwrap();
        assert!(
            asked
                .iter()
                .all(|r| !r.starts_with("TrackBinEmpty") && !r.starts_with("BinEmpty")),
            "{asked:?}"
        );
    }

    #[test]
    fn the_question_names_the_archived_copies_that_are_kept() {
        let (fake, _) = library(two_tracks(), 3);
        let failure = empty_with(&fake.library, &command, Yes(false), &no_recordings).unwrap_err();
        assert!(
            failure
                .message()
                .contains("This cannot be undone. 3 archived duplicate copies are kept."),
            "{}",
            failure.message()
        );
        let (fake, _) = library(two_tracks(), 1);
        let failure = empty_with(&fake.library, &command, Yes(false), &no_recordings).unwrap_err();
        assert!(
            failure
                .message()
                .contains("1 archived duplicate copy is kept."),
            "{}",
            failure.message()
        );
    }

    #[test]
    fn empty_with_yes_empties_the_tracks_and_the_playlists() {
        let (fake, asked) = library(two_tracks(), 0);
        let lines = empty_with(&fake.library, &command, Yes(true), &no_recordings).unwrap();
        assert_eq!(
            lines,
            [
                "Deleted the audio of 2 tracks for good (freed 3 MB: 2 files)",
                "Purged 2 binned playlists"
            ]
        );
        let asked = asked.lock().unwrap();
        assert!(asked.iter().any(|r| r.starts_with("TrackBinEmpty")));
        assert!(asked.iter().any(|r| r == "BinEmpty"));
    }

    #[test]
    fn an_empty_bin_says_so_and_asks_nothing_that_deletes() {
        let fake = FakeServices::start(Setup {
            library: Some(Box::new(|request| match request {
                LibraryRequest::TrackBinList => LibraryResponse::BinnedTracks(vec![]),
                LibraryRequest::BinList => LibraryResponse::BinEntries(vec![]),
                LibraryRequest::ListBinnedRecordings | LibraryRequest::ListRecordings => {
                    LibraryResponse::Recordings { recordings: vec![] }
                }
                LibraryRequest::ArchiveList => LibraryResponse::ArchiveListing(Default::default()),
                other => panic!("unexpected {other:?}"),
            })),
            ..Setup::default()
        });
        for yes in [false, true] {
            let lines = empty_with(&fake.library, &command, Yes(yes), &no_recordings).unwrap();
            assert_eq!(lines, ["The bin is empty; nothing to delete"]);
        }
    }

    #[test]
    fn the_question_without_a_recordings_source_says_so() {
        let weights = Weights {
            tracks: (1, ByteSize::new(5)),
            playlists: 0,
            recordings: None,
            archived: 0,
        };
        assert_eq!(
            weights.question("mdma bin empty --yes"),
            "Empty the bin? Deletes for good: 1 track (5 bytes), 0 playlists, recordings: not installed. This cannot be undone. Add --yes to do it (`mdma bin empty --yes`)."
        );
    }

    #[test]
    fn a_node_with_no_recordings_source_is_not_installed() {
        let described = vec![];
        let picked = crate::source::pick_with(&described, Capability::Recordings).unwrap_err();
        assert_eq!(
            not_installed_or(picked).to_string(),
            "recordings: not installed (this node has no recordings source)"
        );
        // any other failure is as it is
        assert_eq!(not_installed_or(eyre!("boom")).to_string(), "boom");
    }

    #[test]
    fn empty_refuses_when_a_kind_could_not_be_listed() {
        let fake = FakeServices::start(Setup {
            library: Some(Box::new(|request| match request {
                LibraryRequest::TrackBinList => {
                    LibraryResponse::Error(ProtocolError::InvalidRequest {
                        message: "unknown variant `TrackBinList`".into(),
                    })
                }
                LibraryRequest::BinList => LibraryResponse::BinEntries(vec![]),
                LibraryRequest::ListBinnedRecordings | LibraryRequest::ListRecordings => {
                    LibraryResponse::Recordings { recordings: vec![] }
                }
                LibraryRequest::ArchiveList => LibraryResponse::ArchiveListing(Default::default()),
                other => panic!("unexpected {other:?}"),
            })),
            ..Setup::default()
        });
        let failure = empty_with(&fake.library, &command, Yes(true), &no_recordings).unwrap_err();
        assert!(
            failure.message().starts_with("tracks: "),
            "{}",
            failure.message()
        );
        assert!(
            failure.message().contains("Nothing was deleted"),
            "{}",
            failure.message()
        );
    }
}
