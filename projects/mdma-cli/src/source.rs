mod import;

use crate::args::{Apply, DryRun, NoWait};
use crate::ctx::Ctx;
use crate::local_complete::{complete_sources_in, merge_unlisted};
use crate::output::{display_error, interpret_library, interpret_source, source_label};
use crate::source::import::{finish_import, follow_import_job, is_terminal_phase};
use color_eyre::eyre::eyre;
use color_eyre::Result;
use hicli::{Arg, Success};
use mdma_client::{ClientEnv, SourceClient, SourceName, SourceRequestError};
use playlist_import::SanitizedPlaylistName;
use source_protocol::{
    Capability, CheckPhase, ItemCheckOutcome, ItemCheckResult, QueueState, QueueStatus,
    RequestKind, SourceConfig, SourceDescription, SourceError, SourceRequest, SourceResponse,
};
use std::convert::Infallible;
use std::str::FromStr;

/// Music source name
#[derive(Debug, Clone, PartialEq, Eq, Arg)]
#[arg(positional = "SOURCE-NAME", complete = complete_local_sources)]
pub(crate) struct SourceArg(pub mdma_client::SourceName);

/// The sources whose socket is in the local sources directory (`MDMA_SOURCES_DIR`, else
/// the default), then those the replica's last probe found, that start with `typed`.
/// Never asks the gateway: that would be a network call per keystroke.
fn complete_local_sources(typed: &str) -> Vec<hicli::Candidate> {
    // A hicli completion callback is a plain `fn(&str)` with no context to carry the
    // environment (hicli#47), so it reads the process environment once, here.
    complete_local_sources_in(&ClientEnv::from_process(), typed)
}

fn complete_local_sources_in(env: &ClientEnv, typed: &str) -> Vec<hicli::Candidate> {
    let local = local_sources(env, typed);
    let mut offered = merge_unlisted(local, complete_sources_in(env, typed));
    offered.sort();
    offered
}

/// The sources in the sources directory of `env` (`MDMA_SOURCES_DIR`, else the default)
/// that start with `typed`.
pub(crate) fn local_sources(env: &ClientEnv, typed: &str) -> Vec<hicli::Candidate> {
    let dir = env
        .sources_dir
        .clone()
        .unwrap_or_else(|| mdma_client::node::DEFAULT_SOURCES_DIR.into());
    sources_in(&dir, typed)
}

fn sources_in(dir: &std::path::Path, typed: &str) -> Vec<hicli::Candidate> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut names: Vec<String> = entries
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "sock"))
        .filter_map(|path| Some(path.file_stem()?.to_str()?.to_string()))
        .filter(|name| name.starts_with(typed))
        .collect();
    names.sort();
    names.into_iter().map(|name| (name, None)).collect()
}

impl FromStr for SourceArg {
    type Err = <mdma_client::SourceName as FromStr>::Err;

    fn from_str(s: &str) -> std::result::Result<Self, Self::Err> {
        s.parse().map(Self)
    }
}

impl SourceArg {
    pub(crate) fn name(&self) -> &mdma_client::SourceName {
        &self.0
    }
}

/// Download ID to cancel, as listed by `downloads`
#[derive(Debug, Clone, PartialEq, Eq, Arg)]
#[arg(positional = "ID")]
pub(crate) struct DownloadArg(pub source_protocol::DownloadId);

impl FromStr for DownloadArg {
    type Err = Infallible;

    fn from_str(s: &str) -> std::result::Result<Self, Self::Err> {
        Ok(Self(source_protocol::DownloadId::new(s)))
    }
}

/// Source-specific item identifier (e.g. p123456 for bandcamp)
// Stays a String: no domain rule, the source interprets it.
#[derive(Debug, Clone, PartialEq, Eq, Arg)]
#[arg(positional = "IDENTIFIER")]
pub(crate) struct ItemIdArg(pub String);

/// Playlist slug or URL
// Stays a String: no domain rule, the source interprets it (slug or URL).
#[derive(Debug, Clone, PartialEq, Eq, Arg)]
#[arg(positional = "PLAYLIST")]
pub(crate) struct SourcePlaylistArg(pub String);

/// MDMA playlist name (default: sanitised source title)
#[derive(Debug, Clone, PartialEq, Eq, Arg)]
#[arg(long = "name", metavar = "NAME")]
pub(crate) struct ImportName(pub Option<SanitizedPlaylistName>);

#[derive(Debug, PartialEq, Arg)]
pub(crate) struct ImportPlaylistArgs {
    name: ImportName,
    /// Show the report without syncing or writing the playlist
    dry_run: DryRun,
    /// Print the job id and exit once the import has started
    no_wait: NoWait,
    playlist: SourcePlaylistArg,
}

/// Request timeout for `mdma source playlists`: listing may make several
/// rate-limited upstream requests (e.g. Bandcamp), well beyond the default 5s.
const SOURCE_LISTING_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

/// Request timeout for long-running source operations (`sync`, `resync`,
/// `check-item`, and the resyncs of `check-updates --apply`): the source
/// fetches the whole upstream collection (~8s for 700 Bandcamp items) before
/// it can answer. The `check-updates` job itself is polled with the default
/// timeout.
const SOURCE_LONG_OP_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(60);

/// List available music sources
#[hicli::command]
pub(crate) fn list(ctx: &Ctx) -> Result<()> {
    let gateway = ctx.node().gateway()?;
    let sources =
        mdma_client::list_available_sources(gateway.as_deref(), ctx.node().sources_dir()?)
            .map_err(display_error)?;
    if sources.is_empty() {
        println!("No sources available");
    } else {
        for name in sources {
            println!("{}", name);
        }
    }
    Ok(())
}

/// The capability as it is written on the wire (`devices`), for messages.
fn capability_word(capability: Capability) -> String {
    serde_json::to_value(capability)
        .ok()
        .and_then(|value| value.as_str().map(str::to_string))
        .unwrap_or_else(|| format!("{capability:?}"))
}

/// The failure of [`pick_with`] for a node with no source of the capability; `mdma bin` finds it
/// with `downcast_ref` and says "not installed".
#[derive(Debug, thiserror::Error)]
#[error("no source on this node has the '{word}' capability (is its plugin installed?)")]
pub(crate) struct NoSourceWithCapability {
    pub(crate) word: String,
}

/// The one of `described` whose capabilities include `capability`. Clients address what a source
/// can do, not what it is called (ADR-038 §6.5.5): none is "not installed", several is not a
/// guess.
pub(crate) fn pick_with(
    described: &[(SourceName, SourceDescription)],
    capability: Capability,
) -> Result<SourceName> {
    let word = capability_word(capability);
    let mut found = described
        .iter()
        .filter(|(_, description)| description.capabilities.contains(&capability))
        .map(|(name, _)| name);
    match (found.next(), found.next()) {
        (Some(name), None) => Ok(name.clone()),
        (None, _) => Err(color_eyre::Report::new(NoSourceWithCapability { word })),
        (Some(first), Some(second)) => {
            let names: Vec<String> = [first, second]
                .into_iter()
                .chain(found)
                .map(|name| name.to_string())
                .collect();
            Err(eyre!(
                "several sources have the '{word}' capability: {}",
                names.join(", ")
            ))
        }
    }
}

/// The source on the node that has `capability`, found by asking every source what it is
/// (`Describe`): a source that does not answer is not a candidate. Exactly one must match.
/// Requests to the returned client wait at most `timeout`.
pub(crate) fn source_with(
    ctx: &Ctx,
    capability: Capability,
    timeout: Option<std::time::Duration>,
) -> Result<(SourceName, SourceClient)> {
    let gateway = ctx.node().gateway()?;
    let names = mdma_client::list_available_sources(gateway.as_deref(), ctx.node().sources_dir()?)
        .map_err(display_error)?;
    let mut described = Vec::new();
    for name in names {
        let client = ctx.node().source(name.as_str(), None)?;
        if let Ok(SourceResponse::Description(description)) =
            client.request(&name, &SourceRequest::Describe)
        {
            described.push((name, description));
        }
    }
    let name = pick_with(&described, capability)?;
    let client = ctx.node().source(name.as_str(), timeout)?;
    Ok((name, client))
}

/// Send `request` to the source `name` and interpret the reply with
/// [`interpret_source`]; error responses are reported as they are.
pub(crate) fn source_call<T>(
    source: &SourceClient,
    name: &SourceName,
    request: &SourceRequest,
    accept: impl FnOnce(SourceResponse) -> Option<T>,
) -> Result<T> {
    source_call_with(source, name, request, display_error, accept)
}

/// Send a recordings request to the source `name`, and answer as that source did: the one way
/// every `mdma recordings` command asks (an error response is the failure, as in [`source_call`]).
pub(crate) fn recordings_call(
    source: &SourceClient,
    name: &SourceName,
    request: source_protocol::RecordingsRequest,
) -> Result<source_protocol::RecordingsResponse> {
    source_call(
        source,
        name,
        &SourceRequest::Recordings(request),
        |response| match response {
            SourceResponse::Recordings(response) => Some(response),
            _ => None,
        },
    )
}

/// The failure of an answer that is to another kind of request than the one `asked` (an import,
/// a metadata edit, a bin request, a render).
fn another_kind(asked: &str) -> color_eyre::Report {
    eyre!("the node answered {asked} with the answer to another kind of request")
}

/// The answers to a request, read one kind at a time: the one place that knows which
/// `RecordingsResponse` answers which request, so that a new variant is placed here and nowhere
/// else. A refusal is the failure, in the node's words; an answer of another kind is a failure too.
pub(crate) mod expect {
    use super::another_kind;
    use color_eyre::eyre::eyre;
    use color_eyre::Result;
    use recordings_protocol::{BinError, ImportStatus, PurgeTotals, RenderError, RenderStatus};
    use source_protocol::RecordingsResponse;

    /// The answer to an import request.
    pub(crate) fn import_status(response: RecordingsResponse) -> Result<ImportStatus> {
        match response {
            RecordingsResponse::ImportStatus { status } => Ok(status),
            RecordingsResponse::Error { error } => Err(eyre!("{error}")),
            _ => Err(another_kind("an import request")),
        }
    }

    /// The answer to a metadata edit.
    pub(crate) fn metadata_set(response: RecordingsResponse) -> Result<()> {
        match response {
            RecordingsResponse::MetadataSet { .. } => Ok(()),
            RecordingsResponse::MetadataRefused { error } => Err(eyre!("{error}")),
            RecordingsResponse::Error { error } => Err(eyre!("{error}")),
            _ => Err(another_kind("a metadata request")),
        }
    }

    /// The answer to a bin or restore.
    pub(crate) fn bin(response: RecordingsResponse) -> Result<()> {
        match response {
            RecordingsResponse::Binned { .. } | RecordingsResponse::Restored { .. } => Ok(()),
            RecordingsResponse::BinRefused { error } => Err(eyre!("{error}")),
            RecordingsResponse::Error { error } => Err(eyre!("{error}")),
            _ => Err(another_kind("a bin request")),
        }
    }

    /// The answer to a purge of one recording. A refusal is the failure, as `refused` says it (a
    /// busy node names a command to run, which only the caller knows).
    pub(crate) fn purged(
        response: RecordingsResponse,
        refused: impl FnOnce(&BinError) -> String,
    ) -> Result<PurgeTotals> {
        match response {
            RecordingsResponse::Purged { totals, .. } => Ok(totals),
            RecordingsResponse::BinRefused { error } => Err(eyre!("{}", refused(&error))),
            RecordingsResponse::Error { error } => Err(eyre!("{error}")),
            _ => Err(another_kind("a purge request")),
        }
    }

    /// The answer to an empty bin: how many recordings were purged, and what it came to.
    pub(crate) fn emptied(
        response: RecordingsResponse,
        refused: impl FnOnce(&BinError) -> String,
    ) -> Result<(usize, PurgeTotals)> {
        match response {
            RecordingsResponse::BinEmptied { recordings, totals } => Ok((recordings, totals)),
            RecordingsResponse::BinRefused { error } => Err(eyre!("{}", refused(&error))),
            RecordingsResponse::Error { error } => Err(eyre!("{error}")),
            _ => Err(another_kind("an empty-the-bin request")),
        }
    }

    /// What a restore was answered with.
    #[derive(Debug, Clone, PartialEq)]
    pub(crate) enum Restore {
        /// A binned recording is out of the bin.
        Back,
        /// A purged recording is being re-imported from its card: the job's first status.
        Job(Box<ImportStatus>),
    }

    /// The answer to a restore. A refusal is the failure, as `refused` says it (the restore's
    /// refusals name a command to run, which only the caller knows).
    pub(crate) fn restore(
        response: RecordingsResponse,
        refused: impl FnOnce(&BinError) -> String,
    ) -> Result<Restore> {
        match response {
            RecordingsResponse::Restored { .. } => Ok(Restore::Back),
            RecordingsResponse::ImportStatus { status } => Ok(Restore::Job(Box::new(status))),
            RecordingsResponse::BinRefused { error } => Err(eyre!("{}", refused(&error))),
            RecordingsResponse::Error { error } => Err(eyre!("{error}")),
            _ => Err(another_kind("a restore request")),
        }
    }

    /// The answer to a render request; a refusal is said as `refused` says it.
    pub(crate) fn render_status(
        response: RecordingsResponse,
        refused: impl FnOnce(&RenderError) -> String,
    ) -> Result<RenderStatus> {
        match response {
            RecordingsResponse::RenderStatus { status } => Ok(status),
            RecordingsResponse::RenderRefused { error } => Err(eyre!("{}", refused(&error))),
            RecordingsResponse::Error { error } => Err(eyre!("{error}")),
            _ => Err(another_kind("a render request")),
        }
    }
}

/// Like [`source_call`], with `on_error` deciding how an error response is reported.
/// A source that is not installed reads "source 'x' is not installed"
/// (`SourceRequestError::NotInstalled`), whichever command asked.
fn source_call_with<T>(
    source: &SourceClient,
    name: &SourceName,
    request: &SourceRequest,
    on_error: impl FnOnce(SourceError) -> color_eyre::Report,
    accept: impl FnOnce(SourceResponse) -> Option<T>,
) -> Result<T> {
    interpret_reply(name, source.request(name, request), on_error, accept)
}

/// [`interpret_source`] for the reply of `SourceClient::request`, except that a source that is
/// not installed is reported as exactly that, not as a failed request.
fn interpret_reply<T>(
    name: &SourceName,
    reply: Result<SourceResponse, SourceRequestError>,
    on_error: impl FnOnce(SourceError) -> color_eyre::Report,
    accept: impl FnOnce(SourceResponse) -> Option<T>,
) -> Result<T> {
    match reply {
        Err(e @ SourceRequestError::NotInstalled(_)) => Err(display_error(e)),
        reply => interpret_source(name.as_str(), reply, on_error, accept),
    }
}

/// The failure for an item the source does not have.
fn item_not_found(source: &str, identifier: &str) -> color_eyre::Report {
    eyre!(
        "Item {} not found in your {} collection",
        identifier,
        source
    )
}

/// Report an item-level source error: `ItemNotFound` names the item and source.
fn item_error(source: &str, err: SourceError) -> color_eyre::Report {
    match err {
        SourceError::ItemNotFound { identifier } => item_not_found(source, &identifier),
        other => display_error(other),
    }
}

/// Sync the source (download new items)
#[hicli::command(curried)]
pub(crate) fn sync(source: SourceArg, ctx: &Ctx) -> Result<()> {
    let name = source.name();
    let source = ctx
        .node()
        .source(name.as_str(), Some(SOURCE_LONG_OP_TIMEOUT))?;
    println!("Syncing {}...", name);
    let (total_items, new_items) =
        source_call(
            &source,
            name,
            &SourceRequest::Sync,
            |response| match response {
                SourceResponse::SyncStarted {
                    total_items,
                    new_items,
                } => Some((total_items, new_items)),
                _ => None,
            },
        )?;
    println!("Sync started for {}", name);
    println!("Total items: {}, New items: {}", total_items, new_items);
    Ok(())
}

fn yes_no(yes: bool) -> &'static str {
    if yes {
        "yes"
    } else {
        "no"
    }
}

/// The lines of `status`: what the source describes itself as, whether its config page has
/// everything it requires (`ConfigPage::missing`, the one definition of "configured"; only for a
/// source with `config`), and its download queue (only for a source with `queue`).
fn status_lines(
    description: &SourceDescription,
    config: Option<&SourceConfig>,
    queue: Option<&QueueStatus>,
) -> Vec<String> {
    let capabilities: Vec<String> = description
        .capabilities
        .iter()
        .filter_map(|c| serde_json::to_value(c).ok())
        .filter_map(|v| v.as_str().map(str::to_string))
        .collect();
    let writes = if description.writes.is_empty() {
        "nothing".to_string()
    } else {
        description
            .writes
            .iter()
            .map(|layer| layer.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    };
    let mut lines = vec![
        format!("Source: {} v{}", description.name, description.version),
        "=".repeat(40),
        format!("Capabilities:      {}", capabilities.join(", ")),
        format!("Writes:            {}", writes),
    ];
    if let Some(config) = config {
        let missing: Vec<&str> = description
            .missing(config)
            .into_iter()
            .map(|field| field.label.as_str())
            .collect();
        lines.push(format!("Configured:        {}", yes_no(missing.is_empty())));
        if !missing.is_empty() {
            lines.push(format!("Missing:           {}", missing.join(", ")));
        }
    }
    if let Some(queue) = queue {
        lines.push(format!("Downloads active:  {}", queue.active));
        lines.push(format!("Downloads queued:  {}", queue.queued));
        lines.push(format!("Downloads done:    {}", queue.completed));
        lines.push(format!("Downloads failed:  {}", queue.failed));
        lines.push(format!(
            "Paused:            {}",
            yes_no(queue.state == QueueState::Paused)
        ));
    }
    lines
}

/// Show what the source is, whether it is configured, and its download queue
///
/// The config and queue lines are for sources that have them.
#[hicli::command(curried)]
pub(crate) fn status(source: SourceArg, ctx: &Ctx) -> Result<()> {
    let name = source.name();
    let source = ctx.node().source(name.as_str(), None)?;
    let description = source_call(
        &source,
        name,
        &SourceRequest::Describe,
        |response| match response {
            SourceResponse::Description(description) => Some(description),
            _ => None,
        },
    )?;
    let config = if description.allows_kind(RequestKind::GetConfig) {
        Some(source_call(
            &source,
            name,
            &SourceRequest::GetConfig,
            |response| match response {
                SourceResponse::Config(config) => Some(config),
                _ => None,
            },
        )?)
    } else {
        None
    };
    let queue = if description.allows_kind(RequestKind::GetQueueStatus) {
        Some(source_call(
            &source,
            name,
            &SourceRequest::GetQueueStatus,
            |response| match response {
                SourceResponse::QueueStatus(queue) => Some(queue),
                _ => None,
            },
        )?)
    } else {
        None
    };
    for line in status_lines(&description, config.as_ref(), queue.as_ref()) {
        println!("{line}");
    }
    Ok(())
}

/// List downloads for the source
#[hicli::command(curried)]
pub(crate) fn downloads(source: SourceArg, ctx: &Ctx) -> Result<()> {
    let name = source.name();
    let source = ctx.node().source(name.as_str(), None)?;
    let downloads =
        source_call(
            &source,
            name,
            &SourceRequest::ListDownloads,
            |response| match response {
                SourceResponse::Downloads(downloads) => Some(downloads),
                _ => None,
            },
        )?;
    if downloads.is_empty() {
        println!("No downloads in progress");
        return Ok(());
    }

    println!("Downloads ({}):", downloads.len());
    println!("{}", "=".repeat(65));

    for dl in downloads {
        let progress = if let Some(total) = dl.total_bytes {
            let pct = (dl.downloaded_bytes as f64 / total as f64) * 100.0;
            format!("{:.1}%", pct)
        } else {
            format!("{} bytes", dl.downloaded_bytes)
        };

        let status = match &dl.state {
            source_protocol::DownloadState::Queued => "queued".to_string(),
            source_protocol::DownloadState::Downloading => {
                format!("downloading {}", progress)
            }
            source_protocol::DownloadState::Processing => "processing".to_string(),
            source_protocol::DownloadState::Completed => "completed".to_string(),
            source_protocol::DownloadState::Failed { message } => {
                format!("failed: {}", message)
            }
            source_protocol::DownloadState::Cancelled => "cancelled".to_string(),
        };

        println!("{} | {} - {} | {}", dl.id, dl.artist, dl.title, status);
    }
    Ok(())
}

/// Cancel a download
#[hicli::command(curried)]
pub(crate) fn cancel(source: SourceArg, id: DownloadArg, ctx: &Ctx) -> Result<()> {
    let DownloadArg(id) = id;
    let name = source.name();
    let source = ctx.node().source(name.as_str(), None)?;
    let request = SourceRequest::CancelDownload { id: id.clone() };
    source_call(&source, name, &request, |response| match response {
        SourceResponse::Cancelled { .. } => Some(()),
        _ => None,
    })?;
    println!("Cancelled download: {}", id);
    Ok(())
}

/// Pause all downloads for the source
#[hicli::command(curried)]
pub(crate) fn pause(source: SourceArg, ctx: &Ctx) -> Result<()> {
    let name = source.name();
    let source = ctx.node().source(name.as_str(), None)?;
    source_call(
        &source,
        name,
        &SourceRequest::PauseAll,
        |response| match response {
            SourceResponse::Paused => Some(()),
            _ => None,
        },
    )?;
    println!("Downloads paused");
    Ok(())
}

/// Resume downloads for the source
#[hicli::command(curried)]
pub(crate) fn resume(source: SourceArg, ctx: &Ctx) -> Result<()> {
    let name = source.name();
    let source = ctx.node().source(name.as_str(), None)?;
    source_call(
        &source,
        name,
        &SourceRequest::ResumeAll,
        |response| match response {
            SourceResponse::Resumed => Some(()),
            _ => None,
        },
    )?;
    println!("Downloads resumed");
    Ok(())
}

/// Force re-sync of a specific item (bypasses dedup)
#[hicli::command(curried)]
pub(crate) fn resync(source: SourceArg, identifier: ItemIdArg, ctx: &Ctx) -> Result<()> {
    let ItemIdArg(identifier) = identifier;
    let name = source.name();
    let source = ctx
        .node()
        .source(name.as_str(), Some(SOURCE_LONG_OP_TIMEOUT))?;
    println!("Requesting resync of {} from {}...", identifier, name);
    let request = SourceRequest::ResyncItem { identifier };
    let (identifier, tracks_queued) = source_call_with(
        &source,
        name,
        &request,
        |e| item_error(name.as_str(), e),
        |response| match response {
            SourceResponse::ResyncQueued {
                identifier,
                tracks_queued,
            } => Some((identifier, tracks_queued)),
            _ => None,
        },
    )?;
    println!(
        "Queued resync for {} ({} item queued)",
        identifier, tracks_queued
    );
    Ok(())
}

/// Check if a specific item has changed upstream
#[hicli::command(curried)]
pub(crate) fn check_item(source: SourceArg, identifier: ItemIdArg, ctx: &Ctx) -> Result<()> {
    let ItemIdArg(identifier) = identifier;
    let name = source.name();
    let source = ctx
        .node()
        .source(name.as_str(), Some(SOURCE_LONG_OP_TIMEOUT))?;
    let request = SourceRequest::CheckItem { identifier };
    let (identifier, live_track_count, stored_track_count, stale) = source_call_with(
        &source,
        name,
        &request,
        |e| item_error(name.as_str(), e),
        |response| match response {
            SourceResponse::ItemChecked {
                identifier,
                live_track_count,
                stored_track_count,
                stale,
            } => Some((identifier, live_track_count, stored_track_count, stale)),
            _ => None,
        },
    )?;
    if stale {
        println!(
            "STALE {}: live={} stored={}",
            identifier, live_track_count, stored_track_count
        );
    } else {
        println!("OK {}: {} tracks", identifier, stored_track_count);
    }
    Ok(())
}

/// How often `check-updates` asks the source for the progress of its job.
const CHECK_POLL_INTERVAL: std::time::Duration = std::time::Duration::from_secs(2);

/// Consecutive failed polls tolerated before giving up: this many polls, one
/// `CHECK_POLL_INTERVAL` apart (plus the request timeout of each failed one).
const CHECK_POLL_MAX_FAILURES: u32 = 30;

/// The progress line for one checked item.
fn check_result_line(result: &ItemCheckResult) -> String {
    let id = &result.identifier;
    match &result.outcome {
        ItemCheckOutcome::UpToDate { .. } => format!("{id} ok"),
        ItemCheckOutcome::Stale {
            live_track_count,
            stored_track_count,
        } => format!("{id} STALE (live={live_track_count}, stored={stored_track_count})"),
        ItemCheckOutcome::NotInCollection => format!("{id} not in collection (skipping)"),
        ItemCheckOutcome::Failed { reason } => format!("{id} ERROR: {reason}"),
    }
}

/// Totals of a check-updates run.
#[derive(Debug, Default, PartialEq, Eq)]
struct CheckTally {
    stale_ids: Vec<String>,
    fresh_count: usize,
    error_count: usize,
}

impl CheckTally {
    fn add(&mut self, result: &ItemCheckResult) {
        match &result.outcome {
            ItemCheckOutcome::Stale { .. } => self.stale_ids.push(result.identifier.clone()),
            // An item not in this source's collection is skipped, not an error.
            ItemCheckOutcome::UpToDate { .. } | ItemCheckOutcome::NotInCollection => {
                self.fresh_count += 1
            }
            ItemCheckOutcome::Failed { .. } => self.error_count += 1,
        }
    }
}

/// Check the whole source collection for stale items
///
/// # Arguments
///
/// * `apply` - Resync the stale items found
#[hicli::command(curried)]
pub(crate) fn check_updates(source: SourceArg, apply: Apply, ctx: &Ctx) -> Result<()> {
    let name = source.name();
    let apply = apply.0;
    // Start and polls are short requests: the default timeout is enough.
    let source = ctx.node().source(name.as_str(), None)?;
    // Fetch all ItemId values from the library for this source.
    // We use GetFactValues("ItemId") — returns all ItemId values the library knows about.
    let library = ctx.node().library()?;
    let all_item_ids = interpret_library(
        library.request(&library_ipc_client::LibraryRequest::GetFactValues {
            fact_type: library_ipc_client::FactType::new("ItemId"),
        }),
        |response| match response {
            library_ipc_client::LibraryResponse::FactValues(values) => Some(values),
            _ => None,
        },
    )?;

    if all_item_ids.is_empty() {
        println!("No items in library.");
        return Ok(());
    }

    let total = all_item_ids.len();
    // The source checks the items in a background job (one collection fetch,
    // spaced requests, rate-limit waits), so every request here is short.
    let job_id = source_call_with(
        &source,
        name,
        &SourceRequest::CheckUpdates {
            item_ids: all_item_ids,
        },
        |e| match e {
            SourceError::CheckInProgress { job_id } => eyre!(
                "Check NOT started: job {} is already running on {}",
                job_id,
                name
            ),
            e => display_error(e),
        },
        |response| match response {
            SourceResponse::CheckStarted { job_id } => Some(job_id),
            _ => None,
        },
    )?;
    eprintln!("Checking {} items (job {})...", total, job_id);

    let mut tally = CheckTally::default();
    let mut printed = 0usize;
    let mut failures = 0u32;
    loop {
        let status = match source.request(name, &SourceRequest::GetCheckStatus) {
            Ok(SourceResponse::CheckStatus(Some(s))) if s.job_id == job_id => {
                failures = 0;
                s
            }
            other => {
                failures += 1;
                if failures >= CHECK_POLL_MAX_FAILURES {
                    let cause = match other {
                        Ok(SourceResponse::Error(e)) => e.to_string(),
                        Ok(_) => "no status for the job".to_string(),
                        Err(e) => e.to_string(),
                    };
                    return Err(eyre!(
                        "Lost contact with check job {} ({}); the source keeps running it",
                        job_id,
                        cause
                    ));
                }
                std::thread::sleep(CHECK_POLL_INTERVAL);
                continue;
            }
        };

        let Some(new_results) = status.results.get(printed..) else {
            return Err(eyre!(
                "Lost contact with check job {}: its status shows {} results after {} were seen",
                job_id,
                status.results.len(),
                printed
            ));
        };
        for result in new_results {
            printed += 1;
            eprintln!(
                "[{}/{}] {}",
                printed,
                status.total,
                check_result_line(result)
            );
            tally.add(result);
        }

        match &status.phase {
            CheckPhase::Done => break,
            CheckPhase::Failed { message } => {
                return Err(eyre!(
                    "Check failed after {} of {} items: {}",
                    printed,
                    status.total,
                    message
                ));
            }
            CheckPhase::FetchingCollection | CheckPhase::Checking => {
                std::thread::sleep(CHECK_POLL_INTERVAL)
            }
        }
    }
    let CheckTally {
        stale_ids,
        fresh_count,
        error_count,
    } = tally;

    println!(
        "\n{} items stale, {} items up-to-date, {} items errored",
        stale_ids.len(),
        fresh_count,
        error_count
    );

    if stale_ids.is_empty() {
        return Ok(());
    }

    if apply {
        // A resync fetches the whole upstream collection before it answers.
        let source = ctx
            .node()
            .source(name.as_str(), Some(SOURCE_LONG_OP_TIMEOUT))?;
        for id in &stale_ids {
            match source.request(
                name,
                &SourceRequest::ResyncItem {
                    identifier: id.clone(),
                },
            ) {
                Ok(SourceResponse::ResyncQueued { identifier, .. }) => {
                    println!("Queued resync for {}", identifier);
                }
                Ok(SourceResponse::Error(e)) => {
                    eprintln!("Failed to queue resync for {}: {}", id, e);
                }
                Ok(_) => {
                    eprintln!("Unexpected response queueing resync for {}", id);
                }
                Err(e) => {
                    eprintln!("Transport error queueing resync for {}: {}", id, e);
                }
            }
        }
    } else {
        println!("Run with --apply to resync stale items, or resync individually with:");
        for id in &stale_ids {
            println!("  {}", resync_command(ctx, name.as_str(), id));
        }
    }

    Ok(())
}

/// Message for a source that answers `SourceError::Unsupported`.
fn unsupported_message(source: &str, feature: &str) -> String {
    format!("{} does not support {}", source_label(source), feature)
}

/// The failure for a source error; `Unsupported` gets a friendly message naming the source.
fn playlist_source_error(source: &str, feature: &str, err: &SourceError) -> color_eyre::Report {
    if matches!(err, SourceError::Unsupported { .. }) {
        return eyre!("{}", unsupported_message(source, feature));
    }
    display_error(err)
}

/// List the source's playlists
///
/// Only for sources that support playlists.
#[hicli::command(curried)]
pub(crate) fn playlists(source: SourceArg, ctx: &Ctx) -> Result<()> {
    let name = source.name();
    let source = ctx
        .node()
        .source(name.as_str(), Some(SOURCE_LISTING_TIMEOUT))?;
    let playlists = source_call_with(
        &source,
        name,
        &SourceRequest::ListPlaylists,
        |e| playlist_source_error(name.as_str(), "playlists", &e),
        |response| match response {
            SourceResponse::Playlists(playlists) => Some(playlists),
            _ => None,
        },
    )?;
    if playlists.is_empty() {
        println!("No playlists found");
        return Ok(());
    }
    let slug_w = playlists
        .iter()
        .map(|p| p.slug.chars().count())
        .max()
        .unwrap_or(4)
        .max(4);
    let title_w = playlists
        .iter()
        .map(|p| p.title.chars().count())
        .max()
        .unwrap_or(5)
        .max(5);
    println!(
        "{:<slug_w$}  {:<title_w$}  {:>6}  PRIVATE",
        "SLUG", "TITLE", "TRACKS"
    );
    for p in &playlists {
        println!(
            "{:<slug_w$}  {:<title_w$}  {:>6}  {}",
            p.slug,
            p.title,
            p.track_count,
            if p.is_private { "yes" } else { "no" }
        );
    }
    Ok(())
}

/// The command hinted at to follow an import job (name first, as parsed).
pub(crate) fn import_status_command(ctx: &Ctx, source: &str) -> String {
    ctx.command(&format!("source {source} import-status"))
}

/// The command hinted at to force-resync one item.
fn resync_command(ctx: &Ctx, source: &str, identifier: &str) -> String {
    ctx.command(&format!("source {source} resync {identifier}"))
}

/// Message for a refused import: another job holds the single import slot.
fn import_not_started_message(ctx: &Ctx, source: &str, running_job_id: u64) -> String {
    format!(
        "Import NOT started: job {} is already running (see '{}')",
        running_job_id,
        import_status_command(ctx, source)
    )
}

// Import requests return immediately (the job runs server-side), so the
// default request timeout is enough for start and polls.
/// Import a source playlist as an MDMA playlist
///
/// Definitive matches only. Only for sources that support playlists.
#[hicli::command(curried)]
pub(crate) fn import_playlist(
    source: SourceArg,
    args: ImportPlaylistArgs,
    ctx: &Ctx,
) -> Result<Success> {
    let name = source.name();
    let source = ctx.node().source(name.as_str(), None)?;
    let ImportPlaylistArgs {
        name: ImportName(playlist_name),
        dry_run: DryRun(dry_run),
        no_wait: NoWait(no_wait),
        playlist,
    } = args;
    // --name was validated and sanitised at parse time
    let explicit_name = playlist_name.map(|n| {
        if let Some(note) = n.change_note() {
            eprintln!("{note}");
        }
        n.name().as_str().to_string()
    });

    let SourcePlaylistArg(playlist) = playlist;
    let request = SourceRequest::ImportPlaylist {
        playlist,
        name: explicit_name,
        dry_run,
    };
    let job_id = source_call_with(
        &source,
        name,
        &request,
        |e| match e {
            // The running job may be a different playlist or a dry run, so
            // following it would report someone else's result as ours.
            SourceError::ImportInProgress { job_id } => {
                eyre!("{}", import_not_started_message(ctx, name.as_str(), job_id))
            }
            e => playlist_source_error(name.as_str(), "playlist import", &e),
        },
        |response| match response {
            SourceResponse::ImportStarted { job_id } => Some(job_id),
            _ => None,
        },
    )?;
    println!("Import started (job {})", job_id);

    if no_wait {
        println!(
            "Check progress with '{}'",
            import_status_command(ctx, name.as_str())
        );
        return Ok(Success::OK);
    }
    follow_import_job(ctx, &source, name, job_id)
}

/// Show the current or last playlist import job, following it while running
///
/// Only for sources that support playlists.
#[hicli::command(curried)]
pub(crate) fn import_status(source: SourceArg, ctx: &Ctx) -> Result<Success> {
    let name = source.name();
    let source = ctx.node().source(name.as_str(), None)?;
    let status = source_call_with(
        &source,
        name,
        &SourceRequest::GetImportStatus,
        |e| playlist_source_error(name.as_str(), "playlist import", &e),
        |response| match response {
            SourceResponse::ImportStatus(status) => Some(status),
            _ => None,
        },
    )?;
    match status {
        None => {
            println!("No import job");
            Ok(Success::OK)
        }
        Some(status) if is_terminal_phase(&status.phase) => Ok(finish_import(&status)),
        Some(status) => {
            println!("Import job {} is running", status.job_id);
            follow_import_job(ctx, &source, name, status.job_id)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::test_support::{ctx_named, help, parses, run_arg, usage_error};

    #[test]
    fn source_positional_arg_parsers_read_one_word() {
        assert_eq!(
            run_arg::<SourceArg>(&["bandcamp"]),
            Ok(SourceArg(mdma_client::SourceName::new("bandcamp").unwrap()))
        );
        assert_eq!(
            run_arg::<DownloadArg>(&["d-1"]),
            Ok(DownloadArg(source_protocol::DownloadId::new("d-1")))
        );
        assert_eq!(
            run_arg::<ItemIdArg>(&["p123456"]),
            Ok(ItemIdArg("p123456".to_string()))
        );
        assert_eq!(
            run_arg::<SourcePlaylistArg>(&["my-slug"]),
            Ok(SourcePlaylistArg("my-slug".to_string()))
        );
        assert!(run_arg::<SourceArg>(&[]).is_err());
        assert!(run_arg::<DownloadArg>(&[]).is_err());
        assert!(run_arg::<ItemIdArg>(&[]).is_err());
        assert!(run_arg::<SourcePlaylistArg>(&[]).is_err());
    }

    fn checked(id: &str, outcome: ItemCheckOutcome) -> ItemCheckResult {
        ItemCheckResult {
            identifier: id.to_string(),
            outcome,
        }
    }

    #[test]
    fn check_tally_counts_each_outcome() {
        let mut tally = CheckTally::default();
        tally.add(&checked("a", ItemCheckOutcome::UpToDate { track_count: 3 }));
        tally.add(&checked("b", ItemCheckOutcome::NotInCollection));
        tally.add(&checked(
            "c",
            ItemCheckOutcome::Stale {
                live_track_count: 7,
                stored_track_count: 2,
            },
        ));
        tally.add(&checked(
            "d",
            ItemCheckOutcome::Failed {
                reason: "rate limited".to_string(),
            },
        ));
        assert_eq!(
            tally,
            CheckTally {
                stale_ids: vec!["c".to_string()],
                fresh_count: 2,
                error_count: 1,
            }
        );
    }

    #[test]
    fn check_result_lines_name_the_item_and_the_outcome() {
        assert_eq!(
            check_result_line(&checked(
                "p1",
                ItemCheckOutcome::Stale {
                    live_track_count: 7,
                    stored_track_count: 2
                }
            )),
            "p1 STALE (live=7, stored=2)"
        );
        assert_eq!(
            check_result_line(&checked(
                "p2",
                ItemCheckOutcome::Failed {
                    reason: "boom".to_string()
                }
            )),
            "p2 ERROR: boom"
        );
        assert_eq!(
            check_result_line(&checked(
                "p3",
                ItemCheckOutcome::UpToDate { track_count: 1 }
            )),
            "p3 ok"
        );
    }

    fn described(capabilities: &[source_protocol::Capability]) -> SourceDescription {
        use source_protocol::{ConfigField, ConfigFieldKind, ConfigKey, ConfigPage};
        let field = |key: &str, label: &str| ConfigField {
            key: ConfigKey::new(key).unwrap(),
            label: label.to_string(),
            kind: ConfigFieldKind::Text,
            required: true,
        };
        SourceDescription {
            name: SourceName::new("bandcamp").unwrap(),
            version: "1.2".to_string(),
            proto: source_protocol::DESCRIBE_PROTO,
            capabilities: capabilities.iter().copied().collect(),
            writes: [source_protocol::LayerName::Library].into(),
            config: Some(ConfigPage {
                title: "Bandcamp".to_string(),
                fields: vec![field("username", "Username"), field("cookies", "Cookies")],
            }),
        }
    }

    fn config_with(username: source_protocol::ConfigFieldState) -> SourceConfig {
        use source_protocol::{ConfigFieldState, ConfigKey};
        SourceConfig {
            values: [
                (ConfigKey::new("username").unwrap(), username),
                (ConfigKey::new("cookies").unwrap(), ConfigFieldState::Unset),
            ]
            .into(),
        }
    }

    #[test]
    fn status_says_what_the_source_is_and_what_is_missing() {
        use source_protocol::{Capability, ConfigFieldState};
        let description = described(&[Capability::Purchases, Capability::Config]);
        let config = config_with(ConfigFieldState::Text("me".into()));
        let lines = status_lines(&description, Some(&config), None);
        assert_eq!(
            lines,
            [
                "Source: bandcamp v1.2",
                "========================================",
                "Capabilities:      purchases, config",
                "Writes:            library",
                "Configured:        no",
                "Missing:           Cookies",
            ]
        );
    }

    #[test]
    fn status_lists_written_layers_or_nothing() {
        use source_protocol::LayerName;
        let mut description = described(&[]);
        for (writes, expected) in [
            (vec![], "Writes:            nothing"),
            (
                vec![LayerName::Library, LayerName::Recordings],
                "Writes:            library, recordings",
            ),
        ] {
            description.writes = writes.into_iter().collect();
            let lines = status_lines(&description, None, None);
            assert!(lines.contains(&expected.to_string()), "{lines:?}");
        }
    }

    #[test]
    fn status_says_configured_when_nothing_is_missing() {
        use source_protocol::{Capability, ConfigFieldState, ConfigKey};
        let description = described(&[Capability::Config]);
        let mut config = config_with(ConfigFieldState::Text("me".into()));
        config
            .values
            .insert(ConfigKey::new("cookies").unwrap(), ConfigFieldState::Set);
        let lines = status_lines(&description, Some(&config), None);
        assert!(
            lines.contains(&"Configured:        yes".to_string()),
            "{lines:?}"
        );
        assert!(!lines.iter().any(|l| l.starts_with("Missing")), "{lines:?}");
    }

    #[test]
    fn status_shows_the_queue_only_when_given_one() {
        use source_protocol::Capability;
        let description = described(&[Capability::Purchases]);
        let without = status_lines(&description, None, None);
        assert!(!without.iter().any(|l| l.starts_with("Configured")));
        assert!(!without.iter().any(|l| l.starts_with("Downloads")));

        let queue = QueueStatus {
            active: 1,
            queued: 2,
            completed: 3,
            failed: 4,
            state: QueueState::Paused,
        };
        let lines = status_lines(&description, None, Some(&queue));
        assert_eq!(
            lines[4..],
            [
                "Downloads active:  1",
                "Downloads queued:  2",
                "Downloads done:    3",
                "Downloads failed:  4",
                "Paused:            yes",
            ]
        );
    }

    #[test]
    fn check_updates_words_its_own_apply_help() {
        let help = help(&["source", "bandcamp", "check-updates", "--help"]);
        assert!(help.contains("Resync the stale items found"), "{help}");
    }

    use playlist_import::sanitize_playlist_name;
    use pretty_assertions::assert_eq;

    fn with_capabilities(
        name: &str,
        capabilities: &[Capability],
    ) -> (SourceName, SourceDescription) {
        let name = SourceName::new(name).unwrap();
        let description = SourceDescription {
            name: name.clone(),
            capabilities: capabilities.iter().copied().collect(),
            ..described(&[])
        };
        (name, description)
    }

    #[test]
    fn the_source_that_can_do_it_is_found_by_what_it_can_do() {
        let sources = [
            with_capabilities("bandcamp", &[Capability::Purchases]),
            with_capabilities("usb", &[Capability::Devices]),
        ];
        assert_eq!(
            pick_with(&sources, Capability::Devices).unwrap().as_str(),
            "usb"
        );
    }

    #[test]
    fn no_source_that_can_is_not_installed_and_several_is_not_a_guess() {
        let none = [with_capabilities("bandcamp", &[Capability::Purchases])];
        assert_eq!(
            failure_text(pick_with(&none, Capability::Devices)),
            "no source on this node has the 'devices' capability (is its plugin installed?)"
        );
        let two = [
            with_capabilities("usb", &[Capability::Devices]),
            with_capabilities("stick", &[Capability::Devices, Capability::Config]),
        ];
        assert_eq!(
            failure_text(pick_with(&two, Capability::Devices)),
            "several sources have the 'devices' capability: usb, stick"
        );
    }

    #[test]
    fn source_value_args_parse_any_text() {
        assert_eq!(
            "bandcamp".parse::<SourceArg>().unwrap().name().as_str(),
            "bandcamp"
        );
        assert_eq!(
            "d1".parse::<DownloadArg>().unwrap(),
            DownloadArg(source_protocol::DownloadId::new("d1"))
        );
    }

    #[test]
    fn refused_import_message_says_not_started_and_names_the_running_job() {
        let short = ctx_named(None);
        assert_eq!(
            import_not_started_message(&short, "bandcamp", 7),
            "Import NOT started: job 7 is already running (see 'mdma source bandcamp import-status')"
        );
        let named = ctx_named(Some("mdma-stage2.local"));
        assert_eq!(
            import_not_started_message(&named, "bandcamp", 7),
            "Import NOT started: job 7 is already running \
             (see 'mdma --node mdma-stage2.local source bandcamp import-status')"
        );
        assert_eq!(
            resync_command(&named, "bandcamp", "p123"),
            "mdma --node mdma-stage2.local source bandcamp resync p123"
        );
    }

    /// The path a hinted command line reaches, as a user pasting it would.
    fn hinted_path(command: &str) -> Vec<&'static str> {
        let words: Vec<&str> = command.split_whitespace().collect();
        assert_eq!(&words[..2], ["mdma", "source"], "{command}");
        parses(&words[1..])
    }

    #[test]
    fn import_status_hint_parses_to_import_status_for_that_source() {
        let ctx = ctx_named(None);
        for src in ["bandcamp", "beatport"] {
            assert_eq!(
                hinted_path(&import_status_command(&ctx, src)),
                ["source", "import-status"]
            );
            // The refusal message embeds the same hint.
            assert!(import_not_started_message(&ctx, src, 1)
                .contains(&import_status_command(&ctx, src)));
        }
    }

    #[test]
    fn resync_hint_parses_to_resync_for_that_source() {
        assert_eq!(
            hinted_path(&resync_command(&ctx_named(None), "bandcamp", "p123")),
            ["source", "resync"]
        );
    }

    #[test]
    fn every_per_source_command_parses_with_the_name_first() {
        let cases: Vec<(Vec<&str>, &str)> = vec![
            (vec!["bandcamp", "sync"], "sync"),
            (vec!["bandcamp", "status"], "status"),
            (vec!["bandcamp", "downloads"], "downloads"),
            (vec!["bandcamp", "cancel", "d1"], "cancel"),
            (vec!["bandcamp", "pause"], "pause"),
            (vec!["bandcamp", "resume"], "resume"),
            (vec!["bandcamp", "resync", "p1"], "resync"),
            (vec!["bandcamp", "check-item", "p1"], "check-item"),
            (
                vec!["bandcamp", "check-updates", "--apply"],
                "check-updates",
            ),
            (vec!["bandcamp", "playlists"], "playlists"),
            (
                vec![
                    "bandcamp",
                    "import-playlist",
                    "my-list",
                    "--name",
                    "x",
                    "--dry-run",
                    "--no-wait",
                ],
                "import-playlist",
            ),
            (vec!["bandcamp", "import-status"], "import-status"),
        ];
        for (args, command) in cases {
            let mut argv = vec!["source"];
            argv.extend(&args);
            assert_eq!(
                parses(&argv),
                ["source", command],
                "{args:?} (curried: the path leaves the source name out)"
            );
        }
    }

    #[test]
    fn import_playlist_args_are_read_in_any_order() {
        assert_eq!(
            run_arg::<ImportPlaylistArgs>(&["my-list", "--name", "x", "--dry-run", "--no-wait"]),
            Ok(ImportPlaylistArgs {
                playlist: SourcePlaylistArg("my-list".into()),
                name: ImportName(Some("x".parse().unwrap())),
                dry_run: DryRun(true),
                no_wait: NoWait(true),
            })
        );
    }

    #[test]
    fn import_playlist_defaults_have_no_flags_set() {
        assert_eq!(
            run_arg::<ImportPlaylistArgs>(&["p"]),
            Ok(ImportPlaylistArgs {
                playlist: SourcePlaylistArg("p".into()),
                name: ImportName(None),
                dry_run: DryRun(false),
                no_wait: NoWait(false),
            })
        );
    }

    #[test]
    fn import_playlist_name_is_sanitized_at_parse_time() {
        let args = run_arg::<ImportPlaylistArgs>(&["p", "--name", "a/b"]).unwrap();
        let name = args.name.0.expect("name given");
        assert!(name.change_note().is_some());
        assert_eq!(name.name().as_str(), sanitize_playlist_name("a/b"));
    }

    #[test]
    fn import_playlist_name_that_sanitizes_to_empty_is_a_usage_error() {
        let e = usage_error(&["source", "bandcamp", "import-playlist", "p", "--name", ""]);
        assert!(e.contains("name sanitizes to empty"), "{e}");
    }

    #[test]
    fn source_list_parses_as_the_global_command() {
        assert_eq!(parses(&["source", "list"]), ["source", "list"]);
    }

    #[test]
    fn source_name_then_command_reaches_the_command() {
        assert_eq!(parses(&["source", "bandcamp", "sync"]), ["source", "sync"]);
    }

    #[test]
    fn unknown_per_source_command_fails() {
        usage_error(&["source", "bandcamp", "frobnicate"]);
    }

    #[test]
    fn source_name_without_command_fails() {
        let e = usage_error(&["source", "bandcamp"]);
        assert!(e.contains("expected a command after `bandcamp`"), "{e}");
    }

    #[test]
    fn misspelled_per_source_command_gets_a_suggestion() {
        let e = usage_error(&["source", "bandcamp", "snyc"]);
        assert!(
            e.contains("no such command after `bandcamp`: `snyc`, did you mean `sync`?"),
            "{e}"
        );
    }

    #[test]
    fn old_name_last_order_is_rejected() {
        // `mdma source sync bandcamp` reads `sync` as the source name.
        usage_error(&["source", "sync", "bandcamp"]);
    }

    #[test]
    fn bandcamp_command_group_is_gone() {
        usage_error(&["bandcamp", "playlists"]);
    }

    #[test]
    fn source_help_lists_list_and_explains_the_name_first_form() {
        let help = help(&["source", "--help"]);
        assert!(help.contains("list"), "{help}");
        assert!(help.contains("SOURCE-NAME"), "{help}");
    }

    #[test]
    fn per_source_help_lists_the_commands() {
        // `source bandcamp --help` shows the group page (accepted).
        let help = help(&["source", "bandcamp", "--help"]);
        for cmd in [
            "sync",
            "status",
            "downloads",
            "cancel",
            "pause",
            "resume",
            "resync",
            "check-item",
            "check-updates",
            "playlists",
            "import-playlist",
            "import-status",
        ] {
            assert!(help.contains(cmd), "missing {cmd} in {help}");
        }
        assert!(help.contains("mdma source bandcamp"), "{help}");
    }

    #[test]
    fn unsupported_message_names_the_source_and_feature() {
        assert_eq!(
            unsupported_message("beatport", "playlist import"),
            "source 'beatport' does not support playlist import"
        );
        assert_eq!(
            unsupported_message("beatport", "playlists"),
            "source 'beatport' does not support playlists"
        );
    }

    // ── source error messages ───────────────────────────────────────────────────

    use crate::test_support::failure_text;

    fn reply_failure(reply: Result<SourceResponse, SourceRequestError>) -> String {
        let name = mdma_client::SourceName::new("ytdlp").unwrap();
        failure_text::<()>(interpret_reply(&name, reply, display_error, |_| None))
    }

    #[test]
    fn a_source_that_is_not_installed_is_reported_as_exactly_that() {
        let missing =
            SourceRequestError::NotInstalled(mdma_client::SourceName::new("ytdlp").unwrap());
        assert_eq!(
            reply_failure(Err(missing)),
            "source 'ytdlp' is not installed"
        );
    }

    #[test]
    fn another_failed_request_still_says_the_request_failed() {
        let broken =
            SourceRequestError::Client(nng_transport::NngClientError::Service("boom".into()));
        assert_eq!(
            reply_failure(Err(broken)),
            "Request to source 'ytdlp' failed: service error: boom"
        );
    }

    #[test]
    fn an_item_not_found_error_names_the_item_and_source() {
        let err = SourceError::ItemNotFound {
            identifier: "p1".to_string(),
        };
        assert_eq!(
            failure_text::<()>(Err(item_error("bandcamp", err))),
            "Item p1 not found in your bandcamp collection"
        );
    }

    #[test]
    fn another_item_error_is_reported_as_it_is() {
        let err = SourceError::NotAuthenticated {
            message: "login first".to_string(),
        };
        assert_eq!(
            failure_text::<()>(Err(item_error("bandcamp", err))),
            "not authenticated: login first"
        );
    }

    #[test]
    fn an_unsupported_source_error_names_the_source_and_feature() {
        let err = SourceError::unsupported("ListPlaylists");
        assert_eq!(
            failure_text::<()>(Err(playlist_source_error("beatport", "playlists", &err))),
            "source 'beatport' does not support playlists"
        );
    }

    #[test]
    fn another_playlist_source_error_is_reported_as_it_is() {
        let err = SourceError::Internal {
            message: "boom".to_string(),
        };
        assert_eq!(
            failure_text::<()>(Err(playlist_source_error("beatport", "playlists", &err))),
            "internal error: boom"
        );
    }
}
