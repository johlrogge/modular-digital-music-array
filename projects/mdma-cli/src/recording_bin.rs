//! `mdma recordings delete | bin | restore | purge | empty`: the recordings' bin (ADR-039 §11,
//! slices D2 and D4). `purge` and `empty` delete the audio of what is in the bin for good.
//!
//! The bin and its states are the library's: `bin` lists what `ListBinnedRecordings` answers, in
//! the lines of `list`. A delete and a restore are requests to the source that has the
//! `Recordings` capability, which writes the facts as the user's; the CLI counts no fact. A
//! recording is named by the start of its id and resolved against the active and the binned
//! recordings together, so an id from `list` and one from `bin` both name it.
//!
//! The restore of a purged recording is a job on the node (an import from the card it came from,
//! slice D3): the CLI follows it with the import's own live view ([`follow_restore`]).

use crate::ctx::Ctx;
use crate::import_view::{follow, with_stdout, Clock, Followed, ImportCommand, Output, Sleeper};
use crate::library::Yes;
use crate::output::library_error;
use crate::recording_set::{resolve, RecordingIdPrefix};
use crate::recordings::{ask_import, list_lines, JsonArg, Pace, SHORT_ID_LEN};
use crate::source::{expect, recordings_call, source_with};
use color_eyre::eyre::eyre;
use color_eyre::Result;
use hicli::{Arg, Failure};
use library_ipc_client::{RecordingId, RecordingInfo, RecordingState};
use mdma_client::{LibraryBackend, SourceClient, SourceName};
use node_discovery::NodeSpec;
use recordings_protocol::{BinError, ImportStatus, PurgeTotals, RecordingsRequest};
use source_protocol::Capability;
use std::collections::{HashMap, HashSet};
use std::time::Duration;
use storage_primitives::ByteSize;

/// How long the recordings source may take: it asks the library for both lists and then writes a
/// fact, each a request that may take the library's 60 s. Asking again is harmless: a recording
/// that is binned is not binned twice, and restoring one that is back says so.
const BIN_TIMEOUT: Duration = Duration::from_secs(120);

/// How long a purge may take: the node deletes the files, then answers (a bin of hours of audio
/// is tens of gigabytes), after the library's reads and a fact write. Asking again finishes
/// whatever a purge left behind.
const PURGE_TIMEOUT: Duration = Duration::from_secs(600);

/// The recording to move to the bin: the start of its id, as `mdma recordings list` shows it
#[derive(Debug, Clone, PartialEq, Eq, Arg)]
#[arg(positional = "ID")]
pub(crate) struct DeleteRefArg(pub RecordingIdPrefix);

/// The recording to bring back: the start of its id, as `mdma recordings bin` shows it
#[derive(Debug, Clone, PartialEq, Eq, Arg)]
#[arg(positional = "ID")]
pub(crate) struct RestoreRefArg(pub RecordingIdPrefix);

/// The recording whose audio to delete for good: the start of its id, as `mdma recordings bin` shows it
#[derive(Debug, Clone, PartialEq, Eq, Arg)]
#[arg(positional = "ID")]
pub(crate) struct PurgeRefArg(pub RecordingIdPrefix);

/// What the user calls the recording: its title, else the date it is published under, else the
/// start of its id.
fn name_of(recording: &RecordingInfo) -> String {
    if let Some(title) = &recording.metadata.title {
        return title.to_string();
    }
    if let Some(date) = recording.date() {
        return date.to_string();
    }
    let id = recording.id.to_string();
    id.get(..SHORT_ID_LEN).unwrap_or(&id).to_string()
}

/// Every recording the library holds, the binned and purged ones and the active ones. The binned
/// list is asked first: a library from before the bin cannot parse it, and then nothing is
/// resolved against a list that would show a binned recording as active.
fn everything(library: &LibraryBackend) -> Result<Vec<RecordingInfo>> {
    let mut all = library.list_binned_recordings().map_err(library_error)?;
    all.extend(library.list_recordings().map_err(library_error)?);
    Ok(all)
}

/// The recording `prefix` names, among all of them, unless its state is one this CLI does not
/// know (a newer node's): nothing is asked of the node about it.
fn find<'a>(all: &'a [RecordingInfo], prefix: &RecordingIdPrefix) -> Result<&'a RecordingInfo> {
    let recording = resolve(all, prefix)?;
    if recording.state == RecordingState::Unknown {
        return Err(eyre!(
            "{} is in a state this mdma does not know; update it. Nothing was changed",
            name_of(recording)
        ));
    }
    Ok(recording)
}

/// Ask the source `name` `request`: `Binned` and `Restored` are the success, a refusal is the
/// failure in the node's words.
fn ask(source: &SourceClient, name: &SourceName, request: RecordingsRequest) -> Result<()> {
    expect::bin(recordings_call(source, name, request)?)
}

/// What `bin` prints: the lines of `list` for the binned recordings, or with `--json` the
/// recordings as the library gave them.
pub(crate) fn bin_text(recordings: &[RecordingInfo], json: JsonArg) -> Result<String> {
    if json.0 {
        return Ok(serde_json::to_string_pretty(recordings)?);
    }
    if recordings.is_empty() {
        return Ok("The bin is empty".to_string());
    }
    Ok(list_lines(recordings).join("\n"))
}

/// The line `delete` says. `command` makes the command of a hint, naming the node the user did.
fn moved_line(recording: &RecordingInfo, command: &dyn Fn(&str) -> String) -> String {
    let name = name_of(recording);
    let restore = command(&format!("recordings restore {}", recording.id));
    match recording.state {
        RecordingState::Active => {
            format!("Moved {name} to the bin; restore with `{restore}`")
        }
        RecordingState::Binned | RecordingState::Purged | RecordingState::Unknown => {
            format!("{name} is in the bin already; restore with `{restore}`")
        }
    }
}

/// The line `restore` says.
fn restored_line(recording: &RecordingInfo, command: &dyn Fn(&str) -> String) -> String {
    format!(
        "Restored {}; `{}` shows it",
        name_of(recording),
        command("recordings list")
    )
}

/// Move the recording `prefix` names to the bin; the line to say.
pub(crate) fn delete_with(
    library: &LibraryBackend,
    source: &SourceClient,
    name: &SourceName,
    command: &dyn Fn(&str) -> String,
    prefix: &RecordingIdPrefix,
) -> Result<String> {
    let all = everything(library)?;
    let recording = find(&all, prefix)?;
    ask(source, name, RecordingsRequest::Bin { id: recording.id })?;
    Ok(moved_line(recording, command))
}

/// What a restore of a recording came to.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Restoration {
    /// A binned recording is out of the bin: the line to say.
    Back(String),
    /// A purged recording is being re-imported from its card by a job on the node: the job's first
    /// status, and the recording it restores, to follow it with.
    Job {
        status: Box<ImportStatus>,
        id: RecordingId,
        title: String,
    },
}

/// What the node's refusal of a restore says, with the command to run again where there is one.
fn refusal_text(error: &BinError, command: &dyn Fn(&str) -> String) -> String {
    match error {
        BinError::PurgedNeedsCard { id, .. } => format!(
            "{error} (`{}`)",
            command(&format!("recordings restore {id}"))
        ),
        BinError::JobRunning => format!(
            "{error} (`{}` shows an import's progress)",
            command("recordings import --status")
        ),
        other => other.to_string(),
    }
}

/// Bring the recording `prefix` names back from the bin. A binned recording is out at once; a
/// purged one is the job on the node that copies it back from its card, which is followed
/// ([`follow_restore`]).
pub(crate) fn restore_with(
    library: &LibraryBackend,
    source: &SourceClient,
    name: &SourceName,
    command: &dyn Fn(&str) -> String,
    prefix: &RecordingIdPrefix,
) -> Result<Restoration> {
    let all = everything(library)?;
    let recording = find(&all, prefix)?;
    let response = recordings_call(
        source,
        name,
        RecordingsRequest::Restore { id: recording.id },
    )?;
    Ok(
        match expect::restore(response, |error| refusal_text(error, command))? {
            expect::Restore::Back => Restoration::Back(restored_line(recording, command)),
            expect::Restore::Job(status) => Restoration::Job {
                status,
                id: recording.id,
                title: name_of(recording),
            },
        },
    )
}

/// Follow the restore job of the recording `id`, called `title`, with the same live view as an
/// import: `first` is the status the restore was answered with. It ends with
/// "Restored <title> (N takes copied)". `node` is the `--node` of the command line, which every
/// hint repeats.
#[allow(clippy::too_many_arguments)]
pub(crate) fn follow_restore(
    source: &SourceClient,
    name: &SourceName,
    node: Option<&NodeSpec>,
    id: RecordingId,
    title: &str,
    first: ImportStatus,
    clock: &dyn Clock,
    sleeper: &mut dyn Sleeper,
    out: &mut dyn FnMut(Output),
) -> Result<Followed> {
    let hints = ImportCommand::new(node).with_restoring(id, title);
    let mut ask = || ask_import(source, name, RecordingsRequest::GetImportStatus);
    follow(first, &mut ask, clock, sleeper, &hints, out)
}

/// "1 take", "3 takes".
fn count(n: usize, noun: &str) -> String {
    if n == 1 {
        format!("1 {noun}")
    } else {
        format!("{n} {noun}s")
    }
}

/// What a purge freed, as the node counted it: "freed 1.4 GB: 2 takes; 1 kept because other
/// recordings use them".
fn freed_text(totals: &PurgeTotals) -> String {
    let kept = match totals.takes_kept_shared {
        0 => String::new(),
        n => format!("; {n} kept because other recordings use them"),
    };
    format!(
        "freed {}: {}{kept}",
        totals.freed,
        count(totals.takes_deleted, "take")
    )
}

/// Delete the audio of the recording `prefix` names, which is in the bin; the line to say. The
/// node does it under its job slot and answers when it is done.
pub(crate) fn purge_with(
    library: &LibraryBackend,
    source: &SourceClient,
    name: &SourceName,
    command: &dyn Fn(&str) -> String,
    prefix: &RecordingIdPrefix,
) -> Result<String> {
    let all = everything(library)?;
    let recording = find(&all, prefix)?;
    if recording.state == RecordingState::Active {
        return Err(eyre!(
            "{} is not in the bin; move it there first with `{}`. Nothing was deleted",
            name_of(recording),
            command(&format!("recordings delete {}", recording.id))
        ));
    }
    let response = recordings_call(source, name, RecordingsRequest::Purge { id: recording.id })?;
    let totals = expect::purged(response, |error| refusal_text(error, command))?;
    Ok(if recording.state == RecordingState::Purged {
        // A second purge only finishes what a failed one left behind.
        format!(
            "{}'s audio was deleted already; freed {} of what was left",
            name_of(recording),
            totals.freed
        )
    } else {
        format!(
            "Deleted the audio of {} for good ({})",
            name_of(recording),
            freed_text(&totals)
        )
    })
}

/// The recordings an empty would delete the audio of (the binned ones; a purged one has none
/// left), and about how many bytes that frees: the stored bytes of each distinct take of theirs,
/// less the takes an active recording holds, which stay. (A take a purged recording also lists is
/// counted as it is: whether its file is still there is the node's to know.)
fn bin_weight(recordings: &[RecordingInfo]) -> (usize, ByteSize) {
    let in_state = |state| recordings.iter().filter(move |r| r.state == state);
    let held: HashSet<_> = in_state(RecordingState::Active)
        .flat_map(|recording| recording.parts.iter().map(|part| &part.take))
        .collect();
    let mut sizes = HashMap::new();
    let mut n = 0;
    for recording in in_state(RecordingState::Binned) {
        n += 1;
        for part in &recording.parts {
            if !held.contains(&part.take) {
                sizes.insert(&part.take, part.stored_bytes.unwrap_or(0));
            }
        }
    }
    (n, ByteSize::new(sizes.values().sum()))
}

/// Purge everything in the bin, if `yes`; the line to say. With `yes` the node is asked whenever
/// the bin holds anything (a recording that was purged already may have files a failed purge left
/// behind, which an empty finishes). Without `yes` it is a usage failure that says what would be
/// deleted (how many recordings, about how much), and nothing is asked of the node.
pub(crate) fn empty_with(
    library: &LibraryBackend,
    source: &SourceClient,
    name: &SourceName,
    command: &dyn Fn(&str) -> String,
    yes: Yes,
) -> Result<String, Failure> {
    let all = everything(library)?;
    let in_bin = all.iter().any(|recording| {
        matches!(
            recording.state,
            RecordingState::Binned | RecordingState::Purged
        )
    });
    if !in_bin {
        return Ok("The bin is empty; nothing to delete".to_string());
    }
    let add_yes = command("recordings empty --yes");
    if !yes.0 {
        let (n, size) = bin_weight(&all);
        return Err(Failure::usage(if n == 0 {
            format!(
                "the audio of every recording in the bin is deleted already; nothing is left to \
                 delete except what a failed purge left behind; add --yes to finish that (`{add_yes}`)"
            )
        } else {
            format!(
                "emptying the bin would delete the audio of {} (about {size}) for good; \
                 add --yes to do it (`{add_yes}`)",
                count(n, "recording"),
            )
        }));
    }
    let response = recordings_call(source, name, RecordingsRequest::EmptyBin)?;
    let (recordings, totals) = expect::emptied(response, |error| refusal_text(error, command))?;
    if recordings == 0 && !totals.removed_anything() {
        return Ok("The bin had nothing left to delete".to_string());
    }
    Ok(format!(
        "Deleted the audio of {} for good ({})",
        count(recordings, "recording"),
        freed_text(&totals)
    ))
}

/// `mdma recordings purge`.
pub(crate) fn purge(ctx: &Ctx, prefix: &RecordingIdPrefix) -> Result<()> {
    let library = ctx.node().library()?;
    let (name, source) = source_with(ctx, Capability::Recordings, Some(PURGE_TIMEOUT))?;
    let line = purge_with(&library, &source, &name, &|rest| ctx.command(rest), prefix)?;
    println!("{line}");
    Ok(())
}

/// `mdma recordings empty`.
pub(crate) fn empty(ctx: &Ctx, yes: Yes) -> Result<(), Failure> {
    let library = ctx.node().library()?;
    let (name, source) = source_with(ctx, Capability::Recordings, Some(PURGE_TIMEOUT))?;
    let line = empty_with(&library, &source, &name, &|rest| ctx.command(rest), yes)?;
    println!("{line}");
    Ok(())
}

/// `mdma recordings delete`.
pub(crate) fn delete(ctx: &Ctx, prefix: &RecordingIdPrefix) -> Result<()> {
    let library = ctx.node().library()?;
    let (name, source) = source_with(ctx, Capability::Recordings, Some(BIN_TIMEOUT))?;
    let line = delete_with(&library, &source, &name, &|rest| ctx.command(rest), prefix)?;
    println!("{line}");
    Ok(())
}

/// `mdma recordings restore`.
pub(crate) fn restore(ctx: &Ctx, prefix: &RecordingIdPrefix) -> Result<()> {
    let library = ctx.node().library()?;
    let (name, source) = source_with(ctx, Capability::Recordings, Some(BIN_TIMEOUT))?;
    match restore_with(&library, &source, &name, &|rest| ctx.command(rest), prefix)? {
        Restoration::Back(line) => println!("{line}"),
        Restoration::Job { status, id, title } => {
            let pace = Pace::new();
            let mut sleeper = pace;
            let followed = with_stdout(&pace, |out| {
                follow_restore(
                    &source,
                    &name,
                    ctx.node().node_flag(),
                    id,
                    &title,
                    *status,
                    &pace,
                    &mut sleeper,
                    out,
                )
            })?;
            if followed == Followed::Failed {
                return Err(eyre!("the restore did not finish"));
            }
        }
    }
    Ok(())
}

/// `mdma recordings bin`.
pub(crate) fn list(ctx: &Ctx, json: JsonArg) -> Result<()> {
    let library = ctx.node().library()?;
    let recordings = library.list_binned_recordings().map_err(library_error)?;
    println!("{}", bin_text(&recordings, json)?);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ctx::node_command;
    use crate::test_support::{
        ctx_with_sources, failure_text, fake_source_answering, help, parses, run_arg, usage_error,
        FakeServices, Setup,
    };
    use library_ipc_client::{LibraryRequest, LibraryResponse, RecordingId};
    use pretty_assertions::assert_eq;
    use recordings_protocol::{BinError, RecordingsResponse};
    use source_protocol::{SourceRequest, SourceResponse};
    use storage_primitives::ByteSize;

    /// The recording `n` (below 16): its id starts with the digit `n`, as `n0000000`.
    fn id(n: u128) -> RecordingId {
        RecordingId::new(uuid::Uuid::from_u128(n << 124))
    }

    /// What `n`'s id starts with, as `list` and `bin` show it.
    fn short(n: u128) -> String {
        format!("{n:x}0000000")
    }

    fn prefix(text: &str) -> RecordingIdPrefix {
        text.parse().unwrap()
    }

    /// A recording as the library answers it.
    fn recording(
        n: u128,
        state: &str,
        title: Option<&str>,
        recorded: Option<&str>,
    ) -> RecordingInfo {
        serde_json::from_value(serde_json::json!({
            "id": id(n),
            "recorded": recorded.map(|day| serde_json::json!({"Date": day})),
            "origin": {
                "device": "5b1ce000-0000-4000-8000-000020261201",
                "device_name": "DR-40X",
                "profile": "dr-40x",
                "continuation_missing": false,
            },
            "parts": [],
            "duration_ms": 3_726_000,
            "continuation_missing": false,
            "metadata": title.map_or_else(
                || serde_json::json!({}),
                |title| serde_json::json!({"title": title}),
            ),
            "state": state,
        }))
        .unwrap()
    }

    /// A library holding `active` and `binned`.
    fn library(active: Vec<RecordingInfo>, binned: Vec<RecordingInfo>) -> FakeServices {
        FakeServices::start(Setup {
            library: Some(Box::new(move |request| match request {
                LibraryRequest::ListRecordings => LibraryResponse::Recordings {
                    recordings: active.clone(),
                },
                LibraryRequest::ListBinnedRecordings => LibraryResponse::Recordings {
                    recordings: binned.clone(),
                },
                other => panic!("unexpected {other:?}"),
            })),
            ..Setup::default()
        })
    }

    /// Run `with` against `services`' library and a node whose recordings source answers with
    /// `answer`; what it said, and the requests the source got.
    fn run_against<R>(
        services: &FakeServices,
        answer: impl Fn(RecordingsRequest) -> RecordingsResponse + Send + 'static,
        node: Option<&'static str>,
        with: impl Fn(&LibraryBackend, &SourceClient, &SourceName, &dyn Fn(&str) -> String) -> R,
    ) -> (R, Vec<RecordingsRequest>) {
        let dir = tempfile::tempdir().unwrap();
        let received = fake_source_answering(
            dir.path(),
            "usb",
            &[Capability::Recordings],
            move |request| match request {
                SourceRequest::Recordings(request) => SourceResponse::Recordings(answer(request)),
                other => panic!("the CLI asked for something else: {other:?}"),
            },
        );
        let (name, source) =
            source_with(&ctx_with_sources(dir.path()), Capability::Recordings, None).unwrap();
        let node = node.map(|node| node.parse().unwrap());
        let said = with(&services.library, &source, &name, &|rest| {
            node_command(node.as_ref(), rest)
        });
        let requests = received
            .try_iter()
            .map(|bytes| match serde_json::from_slice(&bytes).unwrap() {
                SourceRequest::Recordings(request) => request,
                other => panic!("not a recordings request: {other:?}"),
            })
            .collect();
        (said, requests)
    }

    fn deleting(
        services: &FakeServices,
        node: Option<&'static str>,
        text: &str,
        answer: impl Fn(RecordingsRequest) -> RecordingsResponse + Send + 'static,
    ) -> (Result<String>, Vec<RecordingsRequest>) {
        let prefix = prefix(text);
        run_against(
            services,
            answer,
            node,
            move |library, source, name, command| {
                delete_with(library, source, name, command, &prefix)
            },
        )
    }

    fn restoring(
        services: &FakeServices,
        node: Option<&'static str>,
        text: &str,
        answer: impl Fn(RecordingsRequest) -> RecordingsResponse + Send + 'static,
    ) -> (Result<String>, Vec<RecordingsRequest>) {
        let prefix = prefix(text);
        run_against(
            services,
            answer,
            node,
            move |library, source, name, command| {
                restore_with(library, source, name, command, &prefix).map(|restoration| {
                    match restoration {
                        Restoration::Back(line) => line,
                        job @ Restoration::Job { .. } => panic!("not a restore by fact: {job:?}"),
                    }
                })
            },
        )
    }

    fn binned(request: RecordingsRequest) -> RecordingsResponse {
        match request {
            RecordingsRequest::Bin { id } => RecordingsResponse::Binned { id },
            RecordingsRequest::Restore { id } => RecordingsResponse::Restored { id },
            other => panic!("unexpected {other:?}"),
        }
    }

    // ---- parsing and help --------------------------------------------------------------

    #[test]
    fn the_commands_parse_and_need_an_id() {
        for command in ["delete", "restore"] {
            assert_eq!(
                parses(&["recordings", command, "00000000"]),
                ["recordings", command]
            );
            usage_error(&["recordings", command]);
            for bad in ["000", "zzzzzzzz"] {
                let text = usage_error(&["recordings", command, bad]);
                assert!(text.contains("recording's id"), "{command} {bad}: {text}");
            }
        }
        assert_eq!(parses(&["recordings", "bin"]), ["recordings", "bin"]);
        assert_eq!(
            parses(&["recordings", "bin", "--json"]),
            ["recordings", "bin"]
        );
        usage_error(&["recordings", "bin", "--xml"]);
        assert_eq!(
            run_arg::<DeleteRefArg>(&["1B2C3D4E"]),
            Ok(DeleteRefArg(prefix("1b2c3d4e")))
        );
        assert_eq!(
            run_arg::<RestoreRefArg>(&["1b2c3d4e"]),
            Ok(RestoreRefArg(prefix("1b2c3d4e")))
        );
    }

    #[test]
    fn the_id_rows_say_where_the_id_comes_from_each_in_its_own_command() {
        // The help wraps its lines: look at the words.
        let words = |text: String| text.split_whitespace().collect::<Vec<_>>().join(" ");
        let text = words(help(&["recordings", "delete", "--help"]));
        assert!(
            text.contains("ID The recording to move to the bin: the start of its id, as `mdma recordings list` shows it"),
            "{text}"
        );
        assert!(text.contains("mdma recordings delete 1b2c3d4e"), "{text}");
        let text = words(help(&["recordings", "restore", "--help"]));
        assert!(
            text.contains("ID The recording to bring back: the start of its id, as `mdma recordings bin` shows it"),
            "{text}"
        );
        assert!(text.contains("mdma recordings restore 1b2c3d4e"), "{text}");
        let text = help(&["recordings", "bin", "--help"]);
        assert!(text.contains("mdma recordings bin --json"), "{text}");
        assert!(text.contains("--json"), "{text}");
        // The group lists them.
        let text = help(&["recordings", "--help"]);
        for command in ["delete", "bin", "restore"] {
            assert!(text.contains(command), "{command}: {text}");
        }
    }

    // ---- delete -----------------------------------------------------------------------

    #[test]
    fn delete_bins_the_recording_and_says_how_to_restore_it() {
        let services = library(
            vec![
                recording(1, "active", Some("Friday night"), Some("2026-03-14")),
                recording(2, "active", None, None),
            ],
            vec![],
        );
        let (said, requests) = deleting(&services, None, &short(1), binned);
        assert_eq!(
            said.unwrap(),
            format!(
                "Moved Friday night to the bin; restore with `mdma recordings restore {}`",
                id(1)
            )
        );
        assert_eq!(requests, [RecordingsRequest::Bin { id: id(1) }]);
    }

    #[test]
    fn a_recording_without_a_title_is_named_by_its_date_and_without_either_by_its_id() {
        let services = library(
            vec![
                recording(1, "active", None, Some("2026-03-14")),
                recording(2, "active", None, None),
            ],
            vec![],
        );
        let (said, _) = deleting(&services, None, &id(1).to_string(), binned);
        assert!(said.unwrap().starts_with("Moved 2026-03-14 to the bin;"));
        let (said, _) = deleting(&services, None, &id(2).to_string(), binned);
        assert!(said
            .unwrap()
            .starts_with(&format!("Moved {} to the bin;", short(2))));
    }

    #[test]
    fn every_hint_keeps_the_node_the_user_named() {
        let services = library(
            vec![recording(1, "active", Some("Friday night"), None)],
            vec![],
        );
        let (said, _) = deleting(&services, Some("mdma-stage2.local"), &short(1), binned);
        assert_eq!(
            said.unwrap(),
            format!(
                "Moved Friday night to the bin; restore with `mdma --node mdma-stage2.local recordings restore {}`",
                id(1)
            )
        );
        let services = library(
            vec![],
            vec![recording(1, "binned", Some("Friday night"), None)],
        );
        let (said, _) = restoring(&services, Some("mdma-stage2.local"), &short(1), binned);
        assert_eq!(
            said.unwrap(),
            "Restored Friday night; `mdma --node mdma-stage2.local recordings list` shows it"
        );
    }

    #[test]
    fn deleting_what_is_in_the_bin_already_says_so() {
        let services = library(
            vec![],
            vec![recording(1, "binned", Some("Friday night"), None)],
        );
        let (said, requests) = deleting(&services, None, &short(1), binned);
        assert_eq!(
            said.unwrap(),
            format!(
                "Friday night is in the bin already; restore with `mdma recordings restore {}`",
                id(1)
            )
        );
        // The node is asked all the same: it writes nothing for it.
        assert_eq!(requests, [RecordingsRequest::Bin { id: id(1) }]);
    }

    #[test]
    fn delete_resolves_the_prefix_and_asks_the_node_for_nothing_when_it_cannot() {
        // Two recordings whose ids start alike.
        let mut twin = recording(1, "active", None, None);
        twin.id = RecordingId::new(uuid::Uuid::from_u128((1 << 124) | 1));
        let services = library(vec![recording(1, "active", None, None), twin], vec![]);
        let (said, requests) = deleting(&services, None, "ffff", binned);
        assert!(failure_text(said).contains("no recording has an id starting with ffff"));
        assert_eq!(requests, vec![]);
        let (said, requests) = deleting(&services, None, "1000", binned);
        let text = failure_text(said);
        assert!(text.contains("starts 2 recordings"), "{text}");
        assert_eq!(requests, vec![]);
    }

    #[test]
    fn the_nodes_refusal_is_the_failure_in_its_words() {
        let services = library(vec![recording(1, "active", None, None)], vec![]);
        let (said, _) = deleting(&services, None, &short(1), |_| {
            RecordingsResponse::BinRefused {
                error: BinError::Library {
                    message: "timed out".into(),
                },
            }
        });
        assert_eq!(
            failure_text(said),
            "the library refused or could not be reached: timed out"
        );
    }

    #[test]
    fn a_node_that_predates_the_bin_refuses_and_nothing_is_deleted() {
        let dir = tempfile::tempdir().unwrap();
        let services = library(vec![recording(1, "active", None, None)], vec![]);
        let received = fake_source_answering(dir.path(), "usb", &[Capability::Recordings], |_| {
            SourceResponse::Error(source_protocol::SourceError::unsupported(
                "unparseable request: unknown variant `Bin`",
            ))
        });
        let (name, source) =
            source_with(&ctx_with_sources(dir.path()), Capability::Recordings, None).unwrap();
        let said = delete_with(
            &services.library,
            &source,
            &name,
            &|rest| node_command(None, rest),
            &prefix(&short(1)),
        );
        let text = failure_text(said);
        assert!(text.contains("unknown variant `Bin`"), "{text}");
        let sent: Vec<_> = received.try_iter().collect();
        assert_eq!(sent.len(), 1, "one request, and no other tried");
    }

    // ---- bin --------------------------------------------------------------------------

    #[test]
    fn the_bin_lists_the_lines_of_list_and_marks_a_purged_recording() {
        let binned = vec![
            recording(1, "binned", Some("Friday night"), Some("2026-03-14")),
            recording(2, "purged", None, Some("2026-03-13")),
        ];
        let text = bin_text(&binned, JsonArg(false)).unwrap();
        assert_eq!(
            text,
            format!(
                "2026-03-14 (recorder clock)  1h02m  0 parts  DR-40X  id {}  Friday night\n\
                 2026-03-13 (recorder clock)  1h02m  0 parts  DR-40X  id {}  (purged: audio gone)",
                short(1),
                short(2)
            )
        );
    }

    #[test]
    fn an_empty_bin_says_so_and_json_is_the_recordings_as_the_library_gave_them() {
        assert_eq!(bin_text(&[], JsonArg(false)).unwrap(), "The bin is empty");
        assert_eq!(bin_text(&[], JsonArg(true)).unwrap(), "[]");
        let binned = vec![recording(1, "binned", Some("Friday night"), None)];
        let back: Vec<RecordingInfo> =
            serde_json::from_str(&bin_text(&binned, JsonArg(true)).unwrap()).unwrap();
        assert_eq!(back, binned);
    }

    // ---- restore ----------------------------------------------------------------------

    #[test]
    fn an_id_from_the_bin_list_resolves_for_restore() {
        // 7 is only in the bin: the active list alone would not know it.
        let services = library(
            vec![recording(1, "active", None, None)],
            vec![recording(7, "binned", Some("Friday night"), None)],
        );
        let (said, requests) = restoring(&services, None, &short(7), binned);
        assert_eq!(
            said.unwrap(),
            "Restored Friday night; `mdma recordings list` shows it"
        );
        assert_eq!(requests, [RecordingsRequest::Restore { id: id(7) }]);
    }

    #[test]
    fn restoring_what_is_not_in_the_bin_is_the_nodes_refusal() {
        let services = library(vec![recording(1, "active", None, None)], vec![]);
        let (said, _) = restoring(&services, None, &short(1), |request| match request {
            RecordingsRequest::Restore { id } => RecordingsResponse::BinRefused {
                error: BinError::NotBinned { id },
            },
            other => panic!("unexpected {other:?}"),
        });
        assert_eq!(
            failure_text(said),
            format!("the recording {} is not in the bin", id(1))
        );
    }

    fn needing_the_card(request: RecordingsRequest) -> RecordingsResponse {
        match request {
            RecordingsRequest::Restore { id } => RecordingsResponse::BinRefused {
                error: BinError::PurgedNeedsCard {
                    id,
                    device_name: Some("DR-40X".into()),
                },
            },
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn restoring_a_purged_recording_without_its_card_says_which_to_attach_and_what_to_run() {
        let services = library(vec![], vec![recording(1, "purged", None, None)]);
        let (said, _) = restoring(&services, None, &short(1), needing_the_card);
        assert_eq!(
            failure_text(said),
            format!(
                "the audio of the recording {0} was purged; attach DR-40X and run restore again (`mdma recordings restore {0}`)",
                id(1)
            )
        );
        // The hint reaches the same node.
        let (said, _) = restoring(
            &services,
            Some("mdma-stage2.local"),
            &short(1),
            needing_the_card,
        );
        assert!(failure_text(said).ends_with(&format!(
            "(`mdma --node mdma-stage2.local recordings restore {}`)",
            id(1)
        )));
    }

    #[test]
    fn restoring_while_a_job_runs_is_refused_with_the_command_that_shows_it() {
        let services = library(vec![], vec![recording(1, "purged", None, None)]);
        let busy = |_| RecordingsResponse::BinRefused {
            error: BinError::JobRunning,
        };
        let (said, _) = restoring(&services, Some("mdma-stage2.local"), &short(1), busy);
        assert_eq!(
            failure_text(said),
            "an import, a render or a purge is running; try again when it has ended (`mdma --node mdma-stage2.local recordings import --status` shows an import's progress)"
        );
    }

    // ---- restoring a purged recording follows the job -------------------------------------

    fn device() -> recordings_protocol::DeviceId {
        "5b1ce000-0000-4000-8000-000020261201".parse().unwrap()
    }

    fn restore_progress(n: u128, done: usize) -> recordings_protocol::ImportProgress {
        recordings_protocol::ImportProgress {
            device: device(),
            device_name: "DR-40X".into(),
            takes_new: 3,
            takes_known: 0,
            takes_done: done,
            bytes_total: storage_primitives::ByteSize::new(3_000_000),
            bytes_done: storage_primitives::ByteSize::new(1_000_000 * done as u64),
            current: None,
            finishing: None,
            failed: vec![],
            started_at: "2026-12-02T10:00:00Z".parse().unwrap(),
            last_done: None,
            selection: None,
            skipped: vec![],
            restoring: Some(id(n)),
        }
    }

    fn restore_summary(n: u128) -> recordings_protocol::ImportSummary {
        recordings_protocol::ImportSummary {
            device: device(),
            device_name: "DR-40X".into(),
            takes_done: 3,
            takes_known: 0,
            bytes_done: storage_primitives::ByteSize::new(3_000_000),
            failed: vec![],
            conflicts: vec![],
            started_at: "2026-12-02T10:00:00Z".parse().unwrap(),
            finished_at: "2026-12-02T10:30:00Z".parse().unwrap(),
            last_done: None,
            selection: None,
            skipped: vec![],
            restoring: Some(id(n)),
        }
    }

    /// Restore the purged recording 1 against a node that answers the restore with the job
    /// running and each look with the next of `looks`; what was said, how it ended, and the
    /// requests the source got.
    fn restoring_and_following(
        node: Option<&'static str>,
        looks: Vec<ImportStatus>,
    ) -> (Followed, Vec<String>, Vec<RecordingsRequest>) {
        use crate::import_view::testing::{FakeClock, FakeSleeper};
        use std::collections::VecDeque;
        use std::sync::Mutex;

        let services = library(
            vec![],
            vec![recording(1, "purged", Some("Friday night"), None)],
        );
        let dir = tempfile::tempdir().unwrap();
        let looks = Mutex::new(VecDeque::from(looks));
        let received = fake_source_answering(
            dir.path(),
            "usb",
            &[Capability::Recordings],
            move |request| match request {
                SourceRequest::Recordings(RecordingsRequest::Restore { .. }) => {
                    SourceResponse::Recordings(RecordingsResponse::ImportStatus {
                        status: ImportStatus::Running(restore_progress(1, 0)),
                    })
                }
                SourceRequest::Recordings(RecordingsRequest::GetImportStatus) => {
                    let status = looks.lock().unwrap().pop_front().expect("a look");
                    SourceResponse::Recordings(RecordingsResponse::ImportStatus { status })
                }
                other => panic!("unexpected {other:?}"),
            },
        );
        let (name, source) =
            source_with(&ctx_with_sources(dir.path()), Capability::Recordings, None).unwrap();
        let node: Option<NodeSpec> = node.map(|node| node.parse().unwrap());
        let restoration = restore_with(
            &services.library,
            &source,
            &name,
            &|rest| node_command(node.as_ref(), rest),
            &prefix(&short(1)),
        )
        .unwrap();
        let Restoration::Job {
            status,
            id: restored,
            title,
        } = restoration
        else {
            panic!("a purged recording is a job, got {restoration:?}");
        };
        assert_eq!((restored, title.as_str()), (id(1), "Friday night"));
        let clock = FakeClock(std::cell::Cell::new(0));
        let mut sleeper = FakeSleeper::new(&clock, 100);
        let mut said = Vec::new();
        let followed = follow_restore(
            &source,
            &name,
            node.as_ref(),
            restored,
            &title,
            *status,
            &clock,
            &mut sleeper,
            &mut |output| {
                said.push(match output {
                    Output::Line(text) | Output::Live { text, .. } => text,
                })
            },
        )
        .unwrap();
        let requests = received
            .try_iter()
            .map(|bytes| match serde_json::from_slice(&bytes).unwrap() {
                SourceRequest::Recordings(request) => request,
                other => panic!("not a recordings request: {other:?}"),
            })
            .collect();
        (followed, said, requests)
    }

    #[test]
    fn restoring_a_purged_recording_follows_the_job_to_the_summary() {
        let (followed, said, requests) = restoring_and_following(
            None,
            vec![
                ImportStatus::Running(restore_progress(1, 2)),
                ImportStatus::Finished(restore_summary(1)),
            ],
        );
        assert_eq!(followed, Followed::Finished);
        assert_eq!(
            said.first().map(String::as_str),
            Some("Restoring from DR-40X: 3 takes to copy back (3 MB)")
        );
        assert_eq!(
            said.last().map(String::as_str),
            Some("Restored Friday night (3 takes copied)")
        );
        // One request to restore, then a look at the import status for each status followed.
        assert_eq!(
            requests,
            [
                RecordingsRequest::Restore { id: id(1) },
                RecordingsRequest::GetImportStatus,
                RecordingsRequest::GetImportStatus,
            ]
        );
    }

    #[test]
    fn a_restore_that_failed_says_the_recording_is_still_purged_and_how_to_run_it_again() {
        let (followed, said, _) = restoring_and_following(
            Some("mdma-stage2.local"),
            vec![ImportStatus::Failed {
                error: recordings_protocol::ImportError::RestorePartsMissing {
                    recording: id(1),
                    missing: vec!["260314_0099.wav".into()],
                },
                progress: None,
            }],
        );
        assert_eq!(followed, Followed::Failed);
        assert_eq!(
            said.last().map(String::as_str),
            Some(
                format!(
                    "The recording is still purged; attach its card and run mdma --node mdma-stage2.local recordings restore {} again",
                    id(1)
                )
                .as_str()
            )
        );
        assert!(
            said.iter().any(|line| line
                .starts_with("Restore failed: the card does not hold every part")
                && line.contains("260314_0099.wav")),
            "{said:?}"
        );
    }

    #[test]
    fn restoring_a_binned_recording_is_still_one_request_and_no_following() {
        let services = library(
            vec![],
            vec![recording(1, "binned", Some("Friday night"), None)],
        );
        let (said, requests) = restoring(&services, None, &short(1), binned);
        assert_eq!(
            said.unwrap(),
            "Restored Friday night; `mdma recordings list` shows it"
        );
        assert_eq!(requests, [RecordingsRequest::Restore { id: id(1) }]);
    }

    // ---- purge and empty ----------------------------------------------------------------

    /// A recording of the library with one part, of its own take, of `bytes` bytes.
    fn weighing(n: u128, state: &str, title: &str, bytes: u64) -> RecordingInfo {
        weighing_take(n, n, state, title, bytes)
    }

    /// A recording of the library with one part, the take `take`, of `bytes` bytes.
    fn weighing_take(n: u128, take: u128, state: &str, title: &str, bytes: u64) -> RecordingInfo {
        let mut recording = recording(n, state, Some(title), None);
        recording.parts = serde_json::from_value(serde_json::json!([{
            "take": format!("sha256:{}", format!("{take:02x}").repeat(32)),
            "original_name": null,
            "duration_ms": null,
            "stored": "flac",
            "stored_bytes": bytes,
            "format": null,
        }]))
        .unwrap();
        recording
    }

    fn purging(
        services: &FakeServices,
        node: Option<&'static str>,
        text: &str,
        answer: impl Fn(RecordingsRequest) -> RecordingsResponse + Send + 'static,
    ) -> (Result<String>, Vec<RecordingsRequest>) {
        let prefix = prefix(text);
        run_against(
            services,
            answer,
            node,
            move |library, source, name, command| {
                purge_with(library, source, name, command, &prefix)
            },
        )
    }

    fn emptying(
        services: &FakeServices,
        node: Option<&'static str>,
        yes: bool,
        answer: impl Fn(RecordingsRequest) -> RecordingsResponse + Send + 'static,
    ) -> (Result<String, Failure>, Vec<RecordingsRequest>) {
        run_against(
            services,
            answer,
            node,
            move |library, source, name, command| {
                empty_with(library, source, name, command, Yes(yes))
            },
        )
    }

    fn deleted(
        request: RecordingsRequest,
        freed: u64,
        takes: usize,
        kept: usize,
    ) -> RecordingsResponse {
        let totals = PurgeTotals {
            freed: ByteSize::new(freed),
            takes_deleted: takes,
            takes_kept_shared: kept,
        };
        match request {
            RecordingsRequest::Purge { id } => RecordingsResponse::Purged { id, totals },
            RecordingsRequest::EmptyBin => RecordingsResponse::BinEmptied {
                recordings: 2,
                totals,
            },
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn purge_and_empty_parse_and_the_group_lists_them() {
        assert_eq!(
            parses(&["recordings", "purge", "00000000"]),
            ["recordings", "purge"]
        );
        usage_error(&["recordings", "purge"]);
        let text = usage_error(&["recordings", "purge", "zzzzzzzz"]);
        assert!(text.contains("recording's id"), "{text}");
        assert_eq!(parses(&["recordings", "empty"]), ["recordings", "empty"]);
        assert_eq!(
            parses(&["recordings", "empty", "--yes"]),
            ["recordings", "empty"]
        );
        assert_eq!(
            parses(&["recordings", "empty", "-y"]),
            ["recordings", "empty"]
        );
        assert_eq!(
            run_arg::<PurgeRefArg>(&["1B2C3D4E"]),
            Ok(PurgeRefArg(prefix("1b2c3d4e")))
        );
        let text = help(&["recordings", "--help"]);
        for command in ["purge", "empty"] {
            assert!(text.contains(command), "{command}: {text}");
        }
    }

    #[test]
    fn the_help_says_plainly_that_the_audio_is_deleted_for_good() {
        let words = |text: String| text.split_whitespace().collect::<Vec<_>>().join(" ");
        let text = words(help(&["recordings", "purge", "--help"]));
        assert!(
            text.contains("Delete the audio of a recording in the bin for good"),
            "{text}"
        );
        assert!(text.contains("This cannot be undone"), "{text}");
        assert!(
            text.contains("ID The recording whose audio to delete for good: the start of its id, as `mdma recordings bin` shows it"),
            "{text}"
        );
        assert!(text.contains("mdma recordings purge 1b2c3d4e"), "{text}");
        // The way back is one clause, conditional on the card.
        assert!(
            text.contains("can only come back if the original card still holds the files"),
            "{text}"
        );
        assert!(!text.contains("undo it with"), "{text}");
        let text = words(help(&["recordings", "empty", "--help"]));
        assert!(
            text.contains("Delete the audio of every recording in the bin for good"),
            "{text}"
        );
        assert!(text.contains("This cannot be undone"), "{text}");
        assert!(text.contains("--yes"), "{text}");
        assert!(
            text.contains("Confirm: the audio of every recording in the bin is deleted for good"),
            "{text}"
        );
    }

    #[test]
    fn purge_says_what_was_deleted_for_good_and_what_was_kept() {
        let services = library(
            vec![],
            vec![weighing(1, "binned", "Friday night", 3_000_000_000)],
        );
        let (said, requests) = purging(&services, None, &short(1), |request| {
            deleted(request, 1_400_000_000, 2, 1)
        });
        assert_eq!(
            said.unwrap(),
            "Deleted the audio of Friday night for good (freed 1.4 GB: 2 takes; 1 kept because other recordings use them)"
        );
        assert_eq!(requests, [RecordingsRequest::Purge { id: id(1) }]);
        // One take, none kept: the clause is left out.
        let (said, _) = purging(&services, None, &short(1), |request| {
            deleted(request, 50_000_000, 1, 0)
        });
        assert_eq!(
            said.unwrap(),
            "Deleted the audio of Friday night for good (freed 50 MB: 1 take)"
        );
    }

    #[test]
    fn purge_resolves_against_the_bin_and_finishes_one_that_is_purged_already() {
        let services = library(
            vec![recording(1, "active", None, None)],
            vec![recording(2, "purged", Some("Friday night"), None)],
        );
        let (said, requests) = purging(&services, None, &short(2), |request| {
            deleted(request, 0, 0, 0)
        });
        assert_eq!(
            said.unwrap(),
            "Friday night's audio was deleted already; freed 0 bytes of what was left"
        );
        assert_eq!(requests, [RecordingsRequest::Purge { id: id(2) }]);
        let (said, _) = purging(&services, None, &short(2), |request| {
            deleted(request, 1_400_000_000, 1, 0)
        });
        assert_eq!(
            said.unwrap(),
            "Friday night's audio was deleted already; freed 1.4 GB of what was left"
        );
    }

    #[test]
    fn purging_a_recording_that_is_not_in_the_bin_asks_the_node_for_nothing() {
        let services = library(
            vec![recording(1, "active", Some("Friday night"), None)],
            vec![],
        );
        let (said, requests) = purging(&services, Some("mdma-stage2.local"), &short(1), |r| {
            deleted(r, 0, 0, 0)
        });
        assert_eq!(
            failure_text(said),
            format!(
                "Friday night is not in the bin; move it there first with `mdma --node mdma-stage2.local recordings delete {}`. Nothing was deleted",
                id(1)
            )
        );
        assert_eq!(requests, vec![]);
        let (said, requests) = purging(&services, None, "ffff", |r| deleted(r, 0, 0, 0));
        assert!(failure_text(said).contains("no recording has an id starting with ffff"));
        assert_eq!(requests, vec![]);
    }

    #[test]
    fn a_busy_node_refuses_the_purge_with_the_command_that_shows_it_and_the_node() {
        let services = library(vec![], vec![recording(1, "binned", None, None)]);
        let (said, _) = purging(&services, Some("mdma-stage2.local"), &short(1), |_| {
            RecordingsResponse::BinRefused {
                error: BinError::JobRunning,
            }
        });
        assert_eq!(
            failure_text(said),
            "an import, a render or a purge is running; try again when it has ended (`mdma --node mdma-stage2.local recordings import --status` shows an import's progress)"
        );
        let (said, _) = purging(&services, None, &short(1), |_| {
            RecordingsResponse::BinRefused {
                error: BinError::PurgeFailed {
                    recording: id(1),
                    done: 0,
                    message: "cannot delete a take: permission denied".into(),
                },
            }
        });
        assert_eq!(
            failure_text(said),
            format!(
                "the purge of the recording {} did not finish: cannot delete a take: permission denied; run it again",
                id(1)
            )
        );
    }

    #[test]
    fn a_node_that_predates_the_purge_refuses_and_nothing_is_deleted() {
        let dir = tempfile::tempdir().unwrap();
        let services = library(vec![], vec![weighing(1, "binned", "Friday night", 1_000)]);
        let received = fake_source_answering(dir.path(), "usb", &[Capability::Recordings], |_| {
            SourceResponse::Error(source_protocol::SourceError::unsupported(
                "unparseable request: unknown variant `Purge`",
            ))
        });
        let (name, source) =
            source_with(&ctx_with_sources(dir.path()), Capability::Recordings, None).unwrap();
        let command = |rest: &str| node_command(None, rest);
        let said = purge_with(
            &services.library,
            &source,
            &name,
            &command,
            &prefix(&short(1)),
        );
        let text = failure_text(said);
        assert!(text.contains("unknown variant `Purge`"), "{text}");
        let said = empty_with(&services.library, &source, &name, &command, Yes(true));
        let text = said.unwrap_err().message().to_owned();
        assert!(text.contains("unknown variant `Purge`"), "{text}");
        assert_eq!(
            received.try_iter().count(),
            2,
            "one request each, none retried"
        );
    }

    #[test]
    fn empty_without_yes_is_a_usage_failure_that_says_what_would_go_and_asks_for_nothing() {
        let services = library(
            vec![recording(9, "active", None, None)],
            vec![
                weighing(1, "binned", "Friday night", 1_500_000_000),
                weighing(2, "binned", "Saturday", 500_000_000),
                weighing(3, "purged", "Old", 7_000_000_000),
            ],
        );
        let (said, requests) = emptying(&services, Some("mdma-stage2.local"), false, |r| {
            deleted(r, 0, 0, 0)
        });
        let failure = said.unwrap_err();
        assert_eq!(failure.code(), 2, "a usage error");
        assert_eq!(
            failure.message(),
            "emptying the bin would delete the audio of 2 recordings (about 2.0 GB) for good; add --yes to do it (`mdma --node mdma-stage2.local recordings empty --yes`)"
        );
        assert_eq!(requests, vec![], "nothing was asked of the node");
        // One recording says "1 recording".
        let services = library(vec![], vec![weighing(1, "binned", "Friday night", 10)]);
        let (said, _) = emptying(&services, None, false, |r| deleted(r, 0, 0, 0));
        assert!(said.unwrap_err().message().starts_with(
            "emptying the bin would delete the audio of 1 recording (about 10 bytes)"
        ));
    }

    #[test]
    fn empty_with_yes_asks_the_node_and_says_what_was_deleted_for_good() {
        let services = library(
            vec![],
            vec![
                weighing(1, "binned", "Friday night", 1_500_000_000),
                weighing(2, "binned", "Saturday", 500_000_000),
            ],
        );
        let (said, requests) = emptying(&services, None, true, |request| {
            deleted(request, 2_000_000_000, 3, 1)
        });
        assert_eq!(
            said.unwrap(),
            "Deleted the audio of 2 recordings for good (freed 2.0 GB: 3 takes; 1 kept because other recordings use them)"
        );
        assert_eq!(requests, [RecordingsRequest::EmptyBin]);
        let (said, _) = emptying(&services, Some("mdma-stage2.local"), true, |_| {
            RecordingsResponse::BinRefused {
                error: BinError::JobRunning,
            }
        });
        assert!(said.unwrap_err().message().ends_with(
            "(`mdma --node mdma-stage2.local recordings import --status` shows an import's progress)"
        ));
    }

    #[test]
    fn an_empty_bin_says_so_and_asks_for_nothing() {
        let services = library(vec![recording(1, "active", None, None)], vec![]);
        for yes in [false, true] {
            let (said, requests) = emptying(&services, None, yes, |r| deleted(r, 0, 0, 0));
            assert_eq!(said.unwrap(), "The bin is empty; nothing to delete");
            assert_eq!(requests, vec![]);
        }
    }

    #[test]
    fn a_bin_of_purged_recordings_is_emptied_with_yes_to_finish_what_a_failed_purge_left() {
        let services = library(vec![], vec![recording(3, "purged", Some("Old"), None)]);
        // Without --yes: nothing is left but leftovers, and the way to finish them.
        let (said, requests) = emptying(&services, Some("mdma-stage2.local"), false, |r| {
            deleted(r, 0, 0, 0)
        });
        let failure = said.unwrap_err();
        assert_eq!(failure.code(), 2);
        assert_eq!(
            failure.message(),
            "the audio of every recording in the bin is deleted already; nothing is left to delete except what a failed purge left behind; add --yes to finish that (`mdma --node mdma-stage2.local recordings empty --yes`)"
        );
        assert_eq!(requests, vec![]);
        // With --yes: the node is asked once, and says what it freed.
        let (said, requests) =
            emptying(&services, None, true, |_| RecordingsResponse::BinEmptied {
                recordings: 1,
                totals: PurgeTotals {
                    freed: ByteSize::new(50_000_000),
                    takes_deleted: 1,
                    takes_kept_shared: 0,
                },
            });
        assert_eq!(
            said.unwrap(),
            "Deleted the audio of 1 recording for good (freed 50 MB: 1 take)"
        );
        assert_eq!(requests, [RecordingsRequest::EmptyBin]);
        // Nothing was left after all.
        let (said, _) = emptying(&services, None, true, |_| RecordingsResponse::BinEmptied {
            recordings: 0,
            totals: PurgeTotals::none(),
        });
        assert_eq!(said.unwrap(), "The bin had nothing left to delete");
    }

    #[test]
    fn the_size_an_empty_would_free_counts_each_take_once_and_leaves_out_what_stays() {
        // 1 and 2 share the take 7 (1 GB); 3 holds the take 8 that the active recording 9 holds
        // too; the purged recording 4 is not counted.
        let services = library(
            vec![weighing_take(9, 8, "active", "Active", 400_000_000)],
            vec![
                weighing_take(1, 7, "binned", "One", 1_000_000_000),
                weighing_take(2, 7, "binned", "Two", 1_000_000_000),
                weighing_take(3, 8, "binned", "Three", 400_000_000),
                weighing_take(4, 6, "purged", "Four", 9_000_000_000),
            ],
        );
        let (said, _) = emptying(&services, None, false, |r| deleted(r, 0, 0, 0));
        assert!(said
            .unwrap_err()
            .message()
            .starts_with("emptying the bin would delete the audio of 3 recordings (about 1.0 GB)"),);
    }

    // ---- an old library and a newer node ----------------------------------------------

    /// A library from before the bin: it lists every recording as active and cannot parse the
    /// request for the binned ones.
    fn old_library(active: Vec<RecordingInfo>) -> FakeServices {
        FakeServices::start(Setup {
            library: Some(Box::new(move |request| match request {
                LibraryRequest::ListRecordings => LibraryResponse::Recordings {
                    recordings: active.clone(),
                },
                LibraryRequest::ListBinnedRecordings => {
                    LibraryResponse::Error(library_ipc_client::ProtocolError::InvalidRequest {
                        message: "unknown variant `ListBinnedRecordings`".into(),
                    })
                }
                other => panic!("unexpected {other:?}"),
            })),
            ..Setup::default()
        })
    }

    #[test]
    fn against_an_old_library_delete_and_restore_fail_and_the_source_is_never_asked() {
        let services = old_library(vec![recording(1, "active", Some("Friday night"), None)]);
        let (said, requests) = deleting(&services, None, &short(1), binned);
        let text = failure_text(said);
        assert!(text.contains("upgrade the node"), "{text}");
        assert_eq!(requests, vec![]);
        let (said, requests) = restoring(&services, None, &short(1), binned);
        let text = failure_text(said);
        assert!(text.contains("upgrade the node"), "{text}");
        assert_eq!(requests, vec![]);
    }

    #[test]
    fn a_recording_in_a_state_this_cli_does_not_know_is_shown_and_never_acted_on() {
        let services = library(
            vec![],
            vec![recording(1, "archived", Some("Friday night"), None)],
        );
        let (said, requests) = deleting(&services, None, &short(1), binned);
        assert_eq!(
            failure_text(said),
            "Friday night is in a state this mdma does not know; update it. Nothing was changed"
        );
        assert_eq!(requests, vec![]);
        let (said, requests) = restoring(&services, None, &short(1), binned);
        assert!(failure_text(said).contains("does not know"));
        assert_eq!(requests, vec![]);
        let shown = bin_text(
            &[recording(1, "archived", Some("Friday night"), None)],
            JsonArg(false),
        )
        .unwrap();
        assert!(shown.ends_with("Friday night  (unknown state)"), "{shown}");
    }
}
