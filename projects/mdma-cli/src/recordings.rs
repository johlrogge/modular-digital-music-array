//! `mdma recordings`: the recordings the node holds, and importing a recorder's card.
//!
//! The list is the library's own answer (`ListRecordings`, folded by
//! `library_projection::recordings`): the CLI formats it and counts nothing. It goes to the
//! library through the node's gateway, like every other library command. `import` is a request
//! to the source that has the `Recordings` capability (found by that, not by its name): it starts
//! the import on the node, which goes on without the CLI, and follows it until it ends.

use crate::args::OrStdin;
use crate::ctx::Ctx;
use crate::import_view::{
    follow, import_command, status_lines, stopping, with_stdout, Clock, Followed, ImportCommand,
    Output, Sleeper,
};
use crate::library::Yes;
use crate::output::library_error;
use crate::recording_bin::{self, DeleteRefArg, PurgeRefArg, RestoreRefArg};
use crate::recording_card;
use crate::recording_export::{self, ExportArgs};
use crate::recording_set::{self, SetArgs};
use crate::source::{expect, recordings_call, source_with};
use color_eyre::eyre::eyre;
use color_eyre::Result;
use hicli::Arg;
use library_ipc_client::RecordingInfo;
use mdma_client::{LibraryBackend, SourceClient, SourceName};
use recordings_protocol::{DeviceRef, ImportStatus, RecordingsRequest, TakeName};
use recordings_view::{short_id, RecordingRow};
use source_protocol::Capability;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// Record a live input on the node
///
/// Starts recording an input as WAV parts on the node, shows how it goes and stops it. The
/// session runs on the node without the command. The parts wait in the node's capture spool.
///
/// # Examples
///
/// ```sh
/// mdma recordings record start
/// mdma recordings record status
/// mdma recordings record stop
/// mdma recordings record inputs
/// ```
#[hicli::group]
mod record;

/// Print the recordings as JSON, for scripts
#[derive(Debug, Clone, Copy, PartialEq, Eq, Arg)]
#[arg(long = "json")]
pub(crate) struct JsonArg(pub bool);

/// The lines of `list`: each recording, then its parts; a friendly line when there are none.
/// The words are the shared `recordings_view`'s, which the console shows too.
pub(crate) fn list_lines(recordings: &[RecordingInfo]) -> Vec<String> {
    if recordings.is_empty() {
        return vec!["No recordings yet".to_string()];
    }
    recordings
        .iter()
        .flat_map(|recording| RecordingRow::new(recording).lines())
        .collect()
}

/// What `list` prints: the lines, or with `--json` the recordings as the library gave them.
fn list_text(recordings: &[RecordingInfo], json: JsonArg) -> Result<String> {
    if json.0 {
        return Ok(serde_json::to_string_pretty(recordings)?);
    }
    Ok(list_lines(recordings).join("\n"))
}

/// The recordings of the node, newest first, each with its parts
fn list_with(library: &LibraryBackend, json: JsonArg) -> Result<String> {
    let recordings = library.list_recordings().map_err(library_error)?;
    list_text(&recordings, json)
}

/// List the recordings the node holds
///
/// Newest first. Each recording shows when it was made on the recorder's own clock, how
/// long it is, how many files make it, the recorder and the start of its id, labelled `id`
/// (`mdma recordings set` and `export` take it); its files follow, indented. A recording marked (cut short) ends in a file whose continuation the
/// card did not hold.
///
/// # Examples
///
/// ```sh
/// mdma recordings list
/// mdma recordings list --json
/// ```
#[hicli::command]
pub(crate) fn list(json: JsonArg, ctx: &Ctx) -> Result<()> {
    let library = ctx.node().library()?;
    println!("{}", list_with(&library, json)?);
    Ok(())
}

/// How long a request to the recordings source may take. It answers at once, but a node that is
/// busy copying may be slow to look up the card.
const IMPORT_TIMEOUT: Duration = Duration::from_secs(30);

/// The card to import (default: the one registered recorder's card that is attached)
///
/// A kernel name (`sda1`) or a label (`DR-40X`); a label two cards share needs the kernel name.
#[derive(Debug, Clone, PartialEq, Eq, Arg)]
#[arg(long = "device", metavar = "DEVICE")]
pub(crate) struct ImportDeviceArg(pub Option<DeviceRef>);

/// Show how the current or last import is going, and start nothing
#[derive(Debug, Clone, Copy, PartialEq, Eq, Arg)]
#[arg(long = "status")]
pub(crate) struct StatusArg(pub bool);

/// Ask the running import to stop (a copy in progress is abandoned, an encode in progress finishes)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Arg)]
#[arg(long = "stop")]
pub(crate) struct StopArg(pub bool);

/// Import only the recording that has this take among its parts, a file name from the card like 260302_0090 (not a hash; --list shows them), or - for names on stdin (default: the whole card)
///
/// A take is the file name of any part of the recording, with or without `.wav`. `mdma usb show
/// <card>` (for example `mdma usb show DR-40X`) lists the card's recordings and their takes, and
/// so does `--list`. `-` reads take names from stdin, one a line.
#[derive(Debug, Clone, PartialEq, Eq, Arg)]
#[arg(long = "take", metavar = "NAME")]
pub(crate) struct ImportTakeArg(pub Option<OrStdin<TakeName>>);

/// List the card's recordings and whether the library holds them, and import nothing
///
/// One line a recording, the take first: what `--take` accepts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Arg)]
#[arg(long = "list")]
pub(crate) struct ListArg(pub bool);

/// With --list, print the card's recordings as JSON, for scripts
#[derive(Debug, Clone, Copy, PartialEq, Eq, Arg)]
#[arg(long = "json")]
pub(crate) struct ListJsonArg(pub bool);

#[derive(Debug, PartialEq, Arg)]
pub(crate) struct ImportArgs {
    device: ImportDeviceArg,
    take: ImportTakeArg,
    status: StatusArg,
    stop: StopArg,
    list: ListArg,
    json: ListJsonArg,
}

/// What the command is asked to do.
#[derive(Debug, Clone, PartialEq, Eq)]
enum ImportAction {
    /// Import the card, or with a `take` only the recording that has it among its parts.
    Start {
        device: Option<DeviceRef>,
        take: Option<TakeName>,
    },
    /// Import the recordings of the takes named on stdin, one after the other.
    StartFromStdin {
        device: Option<DeviceRef>,
    },
    /// Show what the card holds, and start nothing.
    List {
        device: Option<DeviceRef>,
        json: bool,
    },
    Status,
    Stop,
}

impl ImportArgs {
    fn action(self) -> Result<ImportAction> {
        let Self {
            device,
            take,
            status,
            stop,
            list,
            json,
        } = self;
        if list.0 {
            if take.0.is_some() || status.0 || stop.0 {
                return Err(eyre!(
                    "--list cannot be used with --take, --status or --stop: it only shows what the card holds"
                ));
            }
            return Ok(ImportAction::List {
                device: device.0,
                json: json.0,
            });
        }
        if json.0 {
            return Err(eyre!("--json goes with --list"));
        }
        match (status.0, stop.0, device.0, take.0) {
            (true, true, _, _) => Err(eyre!("--status and --stop cannot be used together")),
            (true, false, None, None) => Ok(ImportAction::Status),
            (false, true, None, None) => Ok(ImportAction::Stop),
            (true, false, _, _) | (false, true, _, _) => Err(eyre!(
                "--device names the card to import and --take the recording; --status and --stop are about the import that is running"
            )),
            (false, false, device, None) => Ok(ImportAction::Start { device, take: None }),
            (false, false, device, Some(OrStdin::Value(take))) => Ok(ImportAction::Start {
                device,
                take: Some(take),
            }),
            (false, false, device, Some(OrStdin::Stdin)) => {
                Ok(ImportAction::StartFromStdin { device })
            }
        }
    }
}

/// Ask the source `name` `request` and read its answer: an error answer is the failure.
pub(crate) fn ask_import(
    source: &SourceClient,
    name: &SourceName,
    request: RecordingsRequest,
) -> Result<ImportStatus> {
    expect::import_status(recordings_call(source, name, request)?)
}

/// Set by SIGINT: the user lets go of the import.
static INTERRUPTED: AtomicBool = AtomicBool::new(false);

extern "C" fn on_interrupt(_: libc::c_int) {
    INTERRUPTED.store(true, Ordering::SeqCst);
}

/// The machine's clock and sleep, and Ctrl-C: waiting is done in short naps so that the
/// interrupt is noticed at once, and the import (on the node) goes on without us. An export
/// takes the interrupt as its cue to stop its render.
#[derive(Clone, Copy)]
pub(crate) struct Pace {
    started: Instant,
}

impl Pace {
    /// Starts the clock, and makes Ctrl-C let go of the command instead of ending it without a
    /// word.
    pub(crate) fn new() -> Self {
        Self::arm_interrupt();
        Self {
            started: Instant::now(),
        }
    }

    /// Make Ctrl-C set the flag [`Sleeper::sleep`] looks at, instead of ending the command.
    pub(crate) fn arm_interrupt() {
        // SAFETY: the handler only stores to an atomic, which is async-signal-safe.
        unsafe {
            libc::signal(
                libc::SIGINT,
                on_interrupt as *const () as libc::sighandler_t,
            );
        }
    }

    /// Give Ctrl-C its default effect again, which ends the command at once. For work that never
    /// looks at the flag, such as a download, whose partial file is the state to resume from.
    pub(crate) fn release_interrupt() {
        // SAFETY: restoring the default disposition of a signal has no preconditions.
        unsafe {
            libc::signal(libc::SIGINT, libc::SIG_DFL);
        }
    }
}

impl Clock for Pace {
    fn now(&self) -> Duration {
        self.started.elapsed()
    }
}

impl Sleeper for Pace {
    fn sleep(&mut self, interval: Duration) -> bool {
        const NAP: Duration = Duration::from_millis(100);
        let until = Instant::now() + interval;
        while Instant::now() < until {
            if INTERRUPTED.load(Ordering::SeqCst) {
                return false;
            }
            std::thread::sleep(NAP);
        }
        !INTERRUPTED.load(Ordering::SeqCst)
    }

    fn acknowledge(&mut self) {
        INTERRUPTED.store(false, Ordering::SeqCst);
    }
}

/// The hints for an import the node reports on: to run it again is to import what it is of (the
/// card is not reported, so it is not repeated).
fn of_status(hints: ImportCommand, status: &ImportStatus) -> ImportCommand {
    if let Some(id) = status.restoring() {
        // The restore's own name is not reported: the start of its id stands for it.
        let id_text = id.to_string();
        return hints.with_restoring(id, short_id(&id_text));
    }
    match status.selection() {
        Some(take) => hints.with_selection(None, take),
        None => hints,
    }
}

/// Do what `action` says of the source that imports recorders' cards, writing through `out`.
fn run_import(
    ctx: &Ctx,
    action: ImportAction,
    clock: &dyn Clock,
    sleeper: &mut dyn Sleeper,
    out: &mut dyn FnMut(Output),
) -> Result<Followed> {
    // The node is resolved here, before anything reads stdin: resolving may ask the person.
    let (name, source) = source_with(ctx, Capability::Recordings, Some(IMPORT_TIMEOUT))?;
    // The hints repeat the `--node` the user gave, so that running one reaches the same node.
    let hints = import_command(ctx.node().node_flag());
    let say = |lines: Vec<String>, out: &mut dyn FnMut(Output)| {
        lines.into_iter().for_each(|line| out(Output::Line(line)));
    };
    match action {
        ImportAction::List { device, json } => {
            recording_card::list(ctx, device, json)?
                .lines()
                .for_each(|line| out(Output::Line(line.to_string())));
            Ok(Followed::Finished)
        }
        // The recordings named on stdin are imported one after the other, up to the first that
        // does not end.
        ImportAction::StartFromStdin { device } => {
            let mut followed = Followed::Finished;
            for take in recording_card::takes_from_stdin()? {
                let one = ImportAction::Start {
                    device: device.clone(),
                    take: Some(take),
                };
                followed = run_import(ctx, one, clock, sleeper, out)?;
                if followed != Followed::Finished {
                    break;
                }
            }
            Ok(followed)
        }
        ImportAction::Status => {
            let status = ask_import(&source, &name, RecordingsRequest::GetImportStatus)?;
            say(status_lines(&status, &of_status(hints, &status)), out);
            Ok(Followed::Finished)
        }
        ImportAction::Stop => {
            let before = ask_import(&source, &name, RecordingsRequest::StopImport)?;
            let hints = of_status(hints, &before);
            if before.is_running() {
                out(Output::Line(stopping(&hints)));
            } else {
                out(Output::Line("No import is running".to_string()));
                say(status_lines(&before, &hints), out);
            }
            Ok(Followed::Finished)
        }
        ImportAction::Start { device, take } => {
            // One recording is a request of its own: a node that does not know it refuses it, and
            // the refusal is the failure. It is never turned into `StartImport`, which would
            // import the whole card. The hints to run it again repeat what it is of.
            let (request, hints) = match take {
                Some(take) => (
                    RecordingsRequest::StartImportRecording {
                        device: device.clone(),
                        take,
                    },
                    hints.with_selection(device.as_ref(), &take),
                ),
                None => (RecordingsRequest::StartImport { device }, hints),
            };
            let started = ask_import(&source, &name, request)?;
            let mut ask = || ask_import(&source, &name, RecordingsRequest::GetImportStatus);
            follow(started, &mut ask, clock, sleeper, &hints, out)
        }
    }
}

/// Import the takes of a recorder's card
///
/// Starts the import on the node and follows it: the takes the library does not hold yet are
/// copied from the card, encoded to FLAC, verified and stored, and each recording is stated.
/// It runs for hours on a full card, at the lowest priority, and goes on without this command:
/// Ctrl-C only stops following, and --status shows how it goes. Taking the card out stops the
/// import (the copy in progress is abandoned); running the command again continues where it
/// stopped.
/// With no --device the one registered recorder's card that is attached is imported.
/// With --take only one recording is imported: the take is the file name of any of its parts,
/// with or without .wav (not a hash), and the whole recording follows (every file a long
/// recording was split into). The rest of the card is left for a later import without --take. A
/// node too old to know --take refuses it; it never imports the whole card instead.
/// To find take names, `mdma usb show <card>` (for example `mdma usb show DR-40X`) lists the
/// card's recordings and their takes; any take name from that list works, with or without .wav.
/// --list shows the same, one line a recording with the take first, and whether the library
/// already holds it: new, partial (some of its files), imported, or binned (in the bin, which
/// the import leaves alone). --json prints that list for scripts. Whether the library holds a
/// recording is told by the file names it kept from earlier imports.
/// With `--take -` the take names are read from stdin, one a line: the first word of each line
/// counts, so the output of --list pipes straight in. Their recordings are imported one after
/// the other.
/// A recording that is in the bin (moved there or purged) is left alone, with every file of it,
/// new continuations included: the import lists such chains and the command that brings the
/// recording back (`mdma recordings restore`).
///
/// # Examples
///
/// ```sh
/// mdma recordings import
/// mdma usb show DR-40X
/// mdma recordings import --take 260302_0090
/// mdma recordings import --list
/// mdma recordings import --list | grep new | mdma recordings import --take -
/// mdma recordings import --device sda1 --take 260302_0090.wav
/// mdma recordings import --device sda1
/// mdma recordings import --status
/// mdma recordings import --stop
/// ```
#[hicli::command]
pub(crate) fn import(args: ImportArgs, ctx: &Ctx) -> Result<()> {
    let action = args.action()?;
    let pace = Pace::new();
    let mut sleeper = pace;
    let followed = with_stdout(&pace, |out| {
        run_import(ctx, action, &pace, &mut sleeper, out)
    });
    match followed? {
        Followed::Failed => Err(eyre!("the import did not finish")),
        Followed::Finished | Followed::Stopped | Followed::Detached => Ok(()),
    }
}

/// Name and describe a recording
///
/// States what the recording is called, who made it, its genre, the date it is published under,
/// a description and a cover image, as facts of the recording on the node. Name the recording by
/// the start of its id, as `mdma recordings list` shows it. Give at least one option; the
/// options left out stay as they are, and a later value replaces an earlier one. Without --date
/// the day on the recorder's clock stands. The cover is a JPEG or PNG of at most 20 MB, sent to
/// the node's console, which holds it under its hash.
///
/// # Examples
///
/// ```sh
/// mdma recordings set 1b2c3d4e --title "Friday night" --artist "DJ Roger"
/// mdma recordings set 1b2c3d4e --genre Techno --date 2026-03-14
/// mdma recordings set 1b2c3d4e --cover ./cover.jpg
/// ```
#[hicli::command]
pub(crate) fn set(args: SetArgs, ctx: &Ctx) -> Result<()> {
    recording_set::run(ctx, args.request()?)
}

/// Export a recording as one normalized file for sharing
///
/// The node joins the recording's parts, raises its level until the peak reaches -1 dBFS, never
/// lowering it (--normalize), converts it (--format, --rate, --depth, --bitrate) and tags it with
/// its title, artist, date, genre, description and cover (`mdma recordings set`); then the file
/// is downloaded into DIR (default: the current directory) under a name made of the artist and
/// title. Name the recording by the start of its id, as `mdma recordings list` shows it.
/// The default is a FLAC of at most 48 kHz and 24 bits, which SoundCloud takes as it is. SoundCloud
/// takes files of up to 4 GB: the command warns before it starts when the file will be bigger
/// (WAV and AIFF grow fastest; FLAC and MP3 are smaller). MP3 is made at 320 kbps unless
/// --bitrate says otherwise, and cannot go above 48 kHz or have a bit depth. WAV cannot carry
/// a cover image; the node refuses it for a recording that has one.
/// The render runs on the node at low priority for as long as it takes, which is minutes for a
/// long recording, and is not started while an import runs. A render made before is found, not
/// made again. Ctrl-C asks the node to stop the render; nothing half-made is kept. Ctrl-C during
/// the download keeps the part; run the command again to resume. An export that Ctrl-C ended
/// exits with code 130.
///
/// # Examples
///
/// ```sh
/// mdma recordings export 1b2c3d4e
/// mdma recordings export 1b2c3d4e --format mp3 --bitrate 192
/// mdma recordings export 1b2c3d4e --format wav --depth 16 --normalize peak:-0.5
/// mdma recordings export 1b2c3d4e --format flac -o ~/soundcloud
/// mdma recordings export 1b2c3d4e --format aiff --rate keep --depth keep --normalize none
/// ```
#[hicli::command]
pub(crate) fn export(args: ExportArgs, ctx: &Ctx) -> Result<hicli::Success> {
    recording_export::run(ctx, args.request())
}

/// Move a recording to the bin
///
/// The recording leaves `mdma recordings list` and waits in the bin (`mdma recordings bin`).
/// Nothing is deleted: its audio, its facts and its card's import records stay, so the card is
/// not imported again, and `mdma recordings restore` brings it back as it was. Name the recording
/// by the start of its id, as `mdma recordings list` shows it. A recording that is in the bin
/// already is left as it is.
///
/// # Examples
///
/// ```sh
/// mdma recordings delete 1b2c3d4e
/// ```
#[hicli::command]
pub(crate) fn delete(id: DeleteRefArg, ctx: &Ctx) -> Result<()> {
    recording_bin::delete(ctx, &id.0)
}

/// List the recordings in the bin
///
/// The same lines as `mdma recordings list`, for the recordings that were moved to the bin with
/// `mdma recordings delete`. A recording marked (purged: audio gone) has had its audio deleted; it
/// can come back only if the original card still holds the files.
///
/// # Examples
///
/// ```sh
/// mdma recordings bin
/// mdma recordings bin --json
/// ```
#[hicli::command]
pub(crate) fn bin(json: JsonArg, ctx: &Ctx) -> Result<()> {
    recording_bin::list(ctx, json)
}

/// Bring a recording back from the bin
///
/// A recording that was moved to the bin with `mdma recordings delete` is listed again, as it
/// was. Name it by the start of its id, as `mdma recordings bin` shows it. If its audio was
/// purged, it can only come back if the original card still holds every file: attach the card
/// and run restore.
///
/// # Examples
///
/// ```sh
/// mdma recordings restore 1b2c3d4e
/// ```
#[hicli::command]
pub(crate) fn restore(id: RestoreRefArg, ctx: &Ctx) -> Result<()> {
    recording_bin::restore(ctx, &id.0)
}

/// Delete the audio of a recording in the bin for good
///
/// This cannot be undone: the recording's audio files and its exports are deleted from the node.
/// Its title, notes and cover stay, and so does the card's import record, so the card is not
/// imported again. Only a recording in the bin can be purged (`mdma recordings delete` moves one
/// there); name it by the start of its id, as `mdma recordings bin` shows it. A take that another
/// recording still uses is kept. The command waits until the files are gone, and is refused
/// while an import or a render runs. Run it again after a failure: it finishes what was left. The
/// audio can only come back if the original card still holds the files (`mdma recordings
/// restore`).
///
/// # Examples
///
/// ```sh
/// mdma recordings purge 1b2c3d4e
/// ```
#[hicli::command]
pub(crate) fn purge(id: PurgeRefArg, ctx: &Ctx) -> Result<()> {
    recording_bin::purge(ctx, &id.0)
}

/// Delete the audio of every recording in the bin for good
///
/// This cannot be undone: the audio files and exports of every recording in the bin
/// (`mdma recordings bin`) are deleted from the node, as `mdma recordings purge` does one by one.
/// Without `--yes` nothing is deleted: the command says how many recordings and about how much it
/// would delete. A take that a recording outside the bin still uses is kept.
///
/// # Arguments
///
/// * `yes` - Confirm: the audio of every recording in the bin is deleted for good
///
/// # Examples
///
/// ```sh
/// mdma recordings empty
/// mdma recordings empty --yes
/// ```
#[hicli::command]
pub(crate) fn empty(yes: Yes, ctx: &Ctx) -> hicli::Outcome {
    recording_bin::empty(ctx, yes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{help, parses, run_arg, usage_error, FakeServices, Setup};
    use library_ipc_client::{
        CanonicalHash, ContentHash, LibraryRequest, LibraryResponse, PartInfo, ProtocolError,
        StoredAs, TakeFormat,
    };
    use pretty_assertions::assert_eq;
    use recordings_protocol::RecordingsResponse;
    use storage_primitives::ByteSize;

    fn hash(byte: &str) -> CanonicalHash {
        CanonicalHash::try_from(ContentHash::new(format!("sha256:{}", byte.repeat(32)))).unwrap()
    }

    fn part(name: Option<&str>, duration_ms: Option<u64>, stored: Option<StoredAs>) -> PartInfo {
        PartInfo {
            take: hash("ab"),
            original_name: name.map(str::to_string),
            duration_ms,
            stored,
            stored_bytes: stored.map(|_| 1_400_000_000),
            format: stored.map(|_| TakeFormat {
                channels: 2,
                sample_rate: 96_000,
                bits_per_sample: 24,
            }),
            pcm_hash: None,
        }
    }

    /// A recording as the library answers it, from JSON as it travels (the reading and the
    /// origin are the facts crate's types).
    fn recording(
        recorded: serde_json::Value,
        origin: bool,
        cut_short: bool,
        parts: Vec<PartInfo>,
    ) -> RecordingInfo {
        let duration: Option<u64> = parts.iter().map(|p| p.duration_ms).sum();
        serde_json::from_value(serde_json::json!({
            "id": "1b2c3d4e-5f60-4718-8293-a4b5c6d7e8f9",
            "recorded": recorded,
            "origin": origin.then(|| serde_json::json!({
                "device": "5b1ce000-0000-4000-8000-000020261201",
                "device_name": "DR-40X",
                "profile": "dr-40x",
                "continuation_missing": cut_short,
            })),
            "parts": parts,
            "duration_ms": duration,
            "continuation_missing": cut_short,
        }))
        .unwrap()
    }

    fn three_parts() -> Vec<PartInfo> {
        vec![
            part(
                Some("260314_0099.wav"),
                Some(3_726_000),
                Some(StoredAs::Flac),
            ),
            part(
                Some("260314_0100.wav"),
                Some(3_726_000),
                Some(StoredAs::Flac),
            ),
            part(
                Some("260314_0101.wav"),
                Some(1_000_000),
                Some(StoredAs::Wav),
            ),
        ]
    }

    #[test]
    fn a_recording_is_one_line_with_its_parts_indented_below() {
        let at = serde_json::json!({"At": "2026-03-14T23:11:37"});
        let lines = list_lines(&[recording(at, true, false, three_parts())]);
        assert_eq!(
            lines,
            [
                "2026-03-14 23:11 (recorder clock)  2h20m  3 parts  DR-40X  id 1b2c3d4e",
                "  260314_0099.wav  1:02:06  FLAC  1.4 GB",
                "  260314_0100.wav  1:02:06  FLAC  1.4 GB",
                "  260314_0101.wav  0:16:40  WAV  1.4 GB",
            ]
        );
    }

    #[test]
    fn each_recording_line_is_followed_by_its_own_parts() {
        let at = serde_json::json!({"At": "2026-03-14T23:11:37"});
        let one = vec![part(
            Some("260329_0118.wav"),
            Some(3_726_000),
            Some(StoredAs::Flac),
        )];
        let lines = list_lines(&[
            recording(at.clone(), true, false, one),
            recording(at, true, true, three_parts()),
        ]);
        assert_eq!(
            lines,
            [
                "2026-03-14 23:11 (recorder clock)  1h02m  1 part  DR-40X  id 1b2c3d4e",
                "  260329_0118.wav  1:02:06  FLAC  1.4 GB",
                "2026-03-14 23:11 (recorder clock)  2h20m  3 parts  DR-40X  id 1b2c3d4e (cut short)",
                "  260314_0099.wav  1:02:06  FLAC  1.4 GB",
                "  260314_0100.wav  1:02:06  FLAC  1.4 GB",
                "  260314_0101.wav  0:16:40  WAV  1.4 GB",
            ]
        );
    }

    #[test]
    fn nothing_recorded_yet_gets_a_friendly_line() {
        assert_eq!(list_lines(&[]), ["No recordings yet"]);
    }

    #[test]
    fn json_is_the_recordings_as_the_library_gave_them() {
        let at = serde_json::json!({"At": "2026-03-14T23:11:37"});
        let recordings = vec![recording(at, true, false, three_parts())];
        let text = list_text(&recordings, JsonArg(true)).unwrap();
        let back: Vec<RecordingInfo> = serde_json::from_str(&text).unwrap();
        assert_eq!(back, recordings);
        assert_eq!(list_text(&[], JsonArg(true)).unwrap(), "[]");
    }

    fn library_answering(
        answer: impl Fn(LibraryRequest) -> LibraryResponse + Send + 'static,
    ) -> FakeServices {
        FakeServices::start(Setup {
            library: Some(Box::new(answer)),
            ..Setup::default()
        })
    }

    #[test]
    fn list_asks_the_library_for_the_recordings_and_prints_them() {
        let at = serde_json::json!({"At": "2026-03-14T23:11:37"});
        let recordings = vec![recording(at, true, true, three_parts())];
        let sent = recordings.clone();
        let services = library_answering(move |request| match request {
            LibraryRequest::ListRecordings => LibraryResponse::Recordings {
                recordings: sent.clone(),
            },
            other => panic!("expected ListRecordings, got {other:?}"),
        });
        let text = list_with(&services.library, JsonArg(false)).unwrap();
        assert!(text.starts_with("2026-03-14 23:11 (recorder clock)  2h20m  3 parts"));
        assert!(text.contains("(cut short)"), "{text}");
        assert_eq!(text.lines().count(), 4);
    }

    #[test]
    fn a_node_without_the_recordings_layer_says_so() {
        let services = library_answering(|_| {
            LibraryResponse::Error(ProtocolError::LayerAbsent {
                layer: library_ipc_client::LayerName::Recordings,
            })
        });
        let failed = list_with(&services.library, JsonArg(false));
        assert_eq!(
            crate::test_support::failure_text(failed),
            "layer not installed: recordings"
        );
    }

    #[test]
    fn the_list_command_parses_with_and_without_json() {
        assert_eq!(parses(&["recordings", "list"]), ["recordings", "list"]);
        assert_eq!(
            parses(&["recordings", "list", "--json"]),
            ["recordings", "list"]
        );
        usage_error(&["recordings"]);
        usage_error(&["recordings", "list", "--xml"]);
        assert_eq!(run_arg::<JsonArg>(&[]), Ok(JsonArg(false)));
        assert_eq!(run_arg::<JsonArg>(&["--json"]), Ok(JsonArg(true)));
    }

    #[test]
    fn the_help_says_what_the_clock_is() {
        let text = help(&["recordings", "list", "--help"]);
        assert!(text.contains("recorder's own clock"), "{text}");
        assert!(text.contains("mdma recordings list --json"), "{text}");
        assert!(text.contains("--json"), "{text}");
    }

    #[test]
    fn the_group_help_says_where_the_id_comes_from() {
        let text = help(&["recordings", "--help"]);
        let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(
            flat.contains(
                "`list` shows each recording's id, which `set`, `export`, `delete` and `restore` take"
            ),
            "{text}"
        );
    }

    #[test]
    fn the_list_help_says_the_id_is_labelled() {
        let text = help(&["recordings", "list", "--help"]);
        let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(flat.contains("labelled `id`"), "{text}");
    }

    // -----------------------------------------------------------------------------------------
    // import

    use crate::import_view::detached;
    use crate::import_view::testing::{FakeClock, FakeSleeper};
    use crate::test_support::{
        ctx_with_sources, ctx_with_sources_on, failure_text, fake_source_answering,
    };
    use recordings_protocol::{
        CurrentTake, DeviceId, ImportError, ImportProgress, ImportSummary, Phase,
    };
    use source_protocol::{SourceRequest, SourceResponse};
    use std::cell::Cell;
    use std::sync::atomic::AtomicUsize;
    use std::sync::Arc;

    fn args(device: Option<&str>, status: bool, stop: bool) -> ImportArgs {
        ImportArgs {
            device: ImportDeviceArg(device.map(|d| d.parse().unwrap())),
            take: ImportTakeArg(None),
            status: StatusArg(status),
            stop: StopArg(stop),
            list: ListArg(false),
            json: ListJsonArg(false),
        }
    }

    fn args_for_take(device: Option<&str>, take: &str) -> ImportArgs {
        ImportArgs {
            take: ImportTakeArg(Some(take.parse().unwrap())),
            ..args(device, false, false)
        }
    }

    fn device_id() -> DeviceId {
        "5b1ce000-0000-4000-8000-000020261201".parse().unwrap()
    }

    fn progress(done: u64) -> ImportProgress {
        ImportProgress {
            device: device_id(),
            device_name: "DR-40X".into(),
            takes_new: 25,
            takes_known: 116,
            takes_done: 2,
            bytes_total: ByteSize::new(52_100_000_000),
            bytes_done: ByteSize::new(done),
            current: Some(CurrentTake {
                number: 3,
                name: "260314_0099.wav".into(),
                phase: Phase::Copying {
                    done: ByteSize::new(done),
                    total: ByteSize::new(2_100_000_000),
                },
                bytes: None,
            }),
            finishing: None,
            failed: vec![],
            started_at: "2026-12-02T10:00:00Z".parse().unwrap(),
            last_done: None,
            selection: None,
            skipped: vec![],
            restoring: None,
        }
    }

    fn summary() -> ImportSummary {
        ImportSummary {
            device: device_id(),
            device_name: "DR-40X".into(),
            takes_done: 25,
            takes_known: 116,
            bytes_done: ByteSize::new(52_100_000_000),
            failed: vec![],
            conflicts: vec![],
            started_at: "2026-12-02T10:00:00Z".parse().unwrap(),
            finished_at: "2026-12-02T11:58:10Z".parse().unwrap(),
            last_done: None,
            selection: None,
            skipped: vec![],
            restoring: None,
        }
    }

    fn whole_card(device: Option<DeviceRef>) -> ImportAction {
        ImportAction::Start { device, take: None }
    }

    fn one_recording(device: Option<&str>, take: &str) -> ImportAction {
        ImportAction::Start {
            device: device.map(|d| d.parse().unwrap()),
            take: Some(take.parse().unwrap()),
        }
    }

    fn status(status: ImportStatus) -> SourceResponse {
        SourceResponse::Recordings(RecordingsResponse::ImportStatus { status })
    }

    fn refusal(error: ImportError) -> SourceResponse {
        SourceResponse::Recordings(RecordingsResponse::Error { error })
    }

    fn lines(outputs: &[Output]) -> Vec<String> {
        outputs
            .iter()
            .map(|output| match output {
                Output::Line(text) | Output::Live { text, .. } => text.clone(),
            })
            .collect()
    }

    /// Run `action` against a node whose recordings source answers with `answer`; what was said,
    /// how it ended, and the requests the source got.
    fn run(
        action: ImportAction,
        patience: usize,
        answer: impl Fn(RecordingsRequest) -> SourceResponse + Send + 'static,
    ) -> (Result<Followed>, Vec<Output>, Vec<RecordingsRequest>) {
        run_on(None, action, patience, answer)
    }

    /// As [`run`], with `--node` given on the command line as `node`.
    fn run_on(
        node: Option<&str>,
        action: ImportAction,
        patience: usize,
        answer: impl Fn(RecordingsRequest) -> SourceResponse + Send + 'static,
    ) -> (Result<Followed>, Vec<Output>, Vec<RecordingsRequest>) {
        let dir = crate::test_support::sources_dir();
        let received = fake_source_answering(
            dir.path(),
            "usb",
            &[Capability::Recordings],
            move |request| match request {
                SourceRequest::Recordings(request) => answer(request),
                other => panic!("the CLI asked for something else: {other:?}"),
            },
        );
        let clock = FakeClock(Cell::new(0));
        let mut sleeper = FakeSleeper::new(&clock, patience);
        let mut outputs = Vec::new();
        let result = run_import(
            &ctx_with_sources_on(dir.path(), node),
            action,
            &clock,
            &mut sleeper,
            &mut |output| outputs.push(output),
        );
        let requests = received
            .try_iter()
            .map(|bytes| match serde_json::from_slice(&bytes).unwrap() {
                SourceRequest::Recordings(request) => request,
                other => panic!("not a recordings request: {other:?}"),
            })
            .collect();
        (result, outputs, requests)
    }

    #[test]
    fn the_import_commands_parse() {
        assert_eq!(parses(&["recordings", "import"]), ["recordings", "import"]);
        for extra in [
            &["--device", "sda1"][..],
            &["--device", "DR-40X"],
            &["--status"],
            &["--stop"],
        ] {
            let mut command = vec!["recordings", "import"];
            command.extend_from_slice(extra);
            assert_eq!(parses(&command), ["recordings", "import"], "{extra:?}");
        }
        usage_error(&["recordings", "import", "--nope"]);
        usage_error(&["recordings", "import", "--device"]);
        assert_eq!(
            run_arg::<ImportDeviceArg>(&["--device", "sda1"]),
            Ok(ImportDeviceArg(Some("sda1".parse().unwrap())))
        );
        assert_eq!(run_arg::<ImportDeviceArg>(&[]), Ok(ImportDeviceArg(None)));
        assert_eq!(run_arg::<StatusArg>(&["--status"]), Ok(StatusArg(true)));
        assert_eq!(run_arg::<StopArg>(&[]), Ok(StopArg(false)));
    }

    #[test]
    fn take_names_a_recording_by_the_file_of_any_part_with_or_without_wav() {
        for take in ["260302_0090", "260302_0090.wav"] {
            assert_eq!(
                parses(&["recordings", "import", "--take", take]),
                ["recordings", "import"],
                "{take}"
            );
            assert_eq!(
                run_arg::<ImportTakeArg>(&["--take", take]),
                Ok(ImportTakeArg(Some("260302_0090.wav".parse().unwrap()))),
                "{take}"
            );
        }
        assert_eq!(
            parses(&[
                "recordings",
                "import",
                "--device",
                "sda1",
                "--take",
                "260302_0090"
            ]),
            ["recordings", "import"]
        );
        assert_eq!(run_arg::<ImportTakeArg>(&[]), Ok(ImportTakeArg(None)));
    }

    #[test]
    fn a_take_that_is_not_a_take_name_is_a_usage_error_that_says_what_one_is() {
        for bad in ["nope", "260302_90", "260302_0090.flac", "261302_0090", ""] {
            let message = usage_error(&["recordings", "import", "--take", bad]);
            assert!(message.contains("--take"), "{bad}: {message}");
            assert!(message.contains("is not a take name"), "{bad}: {message}");
            assert!(message.contains("260302_0090.wav"), "{bad}: {message}");
        }
        usage_error(&["recordings", "import", "--take"]);
    }

    #[test]
    fn the_help_says_what_take_does_and_that_the_rest_waits_for_a_later_import() {
        // The help wraps its lines: look at the words.
        let text = help(&["recordings", "import", "--help"]);
        let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(text.contains("--take=NAME"), "{text}");
        assert!(
            text.contains("any of its parts, with or without .wav"),
            "{text}"
        );
        assert!(text.contains("a later import without --take"), "{text}");
        assert!(
            text.contains("mdma usb show <card>") && text.contains("mdma usb show DR-40X"),
            "{text}"
        );
        assert!(
            text.contains("never imports the whole card instead"),
            "{text}"
        );
        assert!(
            text.contains("mdma recordings import --take 260302_0090"),
            "{text}"
        );
    }

    #[test]
    fn the_help_says_it_goes_on_without_the_command_and_how_to_look() {
        let text = help(&["recordings", "import", "--help"]);
        assert!(text.contains("goes on without this command"), "{text}");
        assert!(text.contains("--status"), "{text}");
        assert!(text.contains("--stop"), "{text}");
        assert!(text.contains("--device"), "{text}");
        assert!(
            text.contains("mdma recordings import --device sda1"),
            "{text}"
        );
    }

    #[test]
    fn what_the_arguments_ask_for_is_one_thing_or_a_usage_error() {
        assert_eq!(args(None, false, false).action().unwrap(), whole_card(None));
        assert_eq!(
            args(Some("sda1"), false, false).action().unwrap(),
            whole_card(Some("sda1".parse().unwrap()))
        );
        assert_eq!(
            args(None, true, false).action().unwrap(),
            ImportAction::Status
        );
        assert_eq!(
            args(None, false, true).action().unwrap(),
            ImportAction::Stop
        );
        assert_eq!(
            failure_text(args(None, true, true).action()),
            "--status and --stop cannot be used together"
        );
        assert!(failure_text(args(Some("sda1"), true, false).action())
            .contains("--device names the card to import"));
        assert_eq!(
            args_for_take(None, "260302_0090").action().unwrap(),
            one_recording(None, "260302_0090")
        );
        assert_eq!(
            args_for_take(Some("sda1"), "260302_0090.wav")
                .action()
                .unwrap(),
            one_recording(Some("sda1"), "260302_0090")
        );
    }

    #[test]
    fn take_dash_reads_the_takes_from_stdin_and_names_nothing_itself() {
        assert_eq!(
            run_arg::<ImportTakeArg>(&["--take", "-"]),
            Ok(ImportTakeArg(Some(OrStdin::Stdin)))
        );
        let from_stdin = ImportArgs {
            take: ImportTakeArg(Some(OrStdin::Stdin)),
            ..args(Some("sda1"), false, false)
        };
        assert_eq!(
            from_stdin.action().unwrap(),
            ImportAction::StartFromStdin {
                device: Some("sda1".parse().unwrap())
            }
        );
        // A dash with status or stop is as much a mistake as a take.
        let mixed = ImportArgs {
            take: ImportTakeArg(Some(OrStdin::Stdin)),
            ..args(None, true, false)
        };
        assert!(failure_text(mixed.action()).contains("--take the recording"));
    }

    #[test]
    fn list_shows_the_card_and_conflicts_with_what_imports_or_asks_about_the_import() {
        let list = |take: Option<&str>, status, stop, json| ImportArgs {
            take: ImportTakeArg(take.map(|take| take.parse().unwrap())),
            list: ListArg(true),
            json: ListJsonArg(json),
            ..args(Some("sda1"), status, stop)
        };
        assert_eq!(
            list(None, false, false, false).action().unwrap(),
            ImportAction::List {
                device: Some("sda1".parse().unwrap()),
                json: false
            }
        );
        assert_eq!(
            list(None, false, false, true).action().unwrap(),
            ImportAction::List {
                device: Some("sda1".parse().unwrap()),
                json: true
            }
        );
        for conflicting in [
            list(Some("260302_0090"), false, false, false),
            list(Some("-"), false, false, false),
            list(None, true, false, false),
            list(None, false, true, false),
        ] {
            assert_eq!(
                failure_text(conflicting.action()),
                "--list cannot be used with --take, --status or --stop: it only shows what the card holds"
            );
        }
    }

    #[test]
    fn json_goes_with_list_only() {
        let json = ImportArgs {
            json: ListJsonArg(true),
            ..args(None, false, false)
        };
        assert_eq!(failure_text(json.action()), "--json goes with --list");
    }

    #[test]
    fn the_list_commands_parse() {
        for extra in [
            &["--list"][..],
            &["--list", "--json"],
            &["--list", "--device", "DR-40X"],
            &["--take", "-"],
        ] {
            let mut command = vec!["recordings", "import"];
            command.extend_from_slice(extra);
            assert_eq!(parses(&command), ["recordings", "import"], "{extra:?}");
        }
        assert_eq!(run_arg::<ListArg>(&["--list"]), Ok(ListArg(true)));
        assert_eq!(run_arg::<ListArg>(&[]), Ok(ListArg(false)));
    }

    #[test]
    fn the_help_says_how_to_find_a_take_and_that_it_is_a_file_name_not_a_hash() {
        let text = help(&["recordings", "import", "--help"]);
        let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(text.contains("a file name from the card"), "{text}");
        assert!(text.contains("not a hash"), "{text}");
        assert!(text.contains("--list"), "{text}");
        assert!(text.contains("--take=NAME"), "{text}");
        assert!(
            text.contains(
                "mdma recordings import --list | grep new | mdma recordings import --take -"
            ),
            "{text}"
        );
        assert!(
            text.contains("mdma usb show DR-40X mdma recordings import --take 260302_0090"),
            "{text}"
        );
    }

    #[test]
    fn take_cannot_be_combined_with_status_or_stop() {
        for (status, stop) in [(true, false), (false, true)] {
            let mixed = ImportArgs {
                take: ImportTakeArg(Some("260302_0090".parse().unwrap())),
                ..args(None, status, stop)
            };
            assert!(failure_text(mixed.action()).contains("--take the recording"));
        }
        let both = ImportArgs {
            take: ImportTakeArg(Some("260302_0090".parse().unwrap())),
            ..args(None, true, true)
        };
        assert_eq!(
            failure_text(both.action()),
            "--status and --stop cannot be used together"
        );
    }

    #[test]
    fn one_recording_is_started_by_a_request_that_names_the_take_and_followed_to_its_summary() {
        let (result, outputs, requests) = run(
            one_recording(Some("sda1"), "260302_0090"),
            100,
            |request| match request {
                RecordingsRequest::StartImportRecording { .. } => {
                    status(ImportStatus::Running(progress(0)))
                }
                RecordingsRequest::GetImportStatus => status(ImportStatus::Finished(summary())),
                other => panic!("unexpected {other:?}"),
            },
        );
        assert_eq!(result.unwrap(), Followed::Finished);
        assert_eq!(
            requests,
            [
                RecordingsRequest::StartImportRecording {
                    device: Some("sda1".parse().unwrap()),
                    take: "260302_0090.wav".parse().unwrap(),
                },
                RecordingsRequest::GetImportStatus,
            ]
        );
        assert!(lines(&outputs)
            .iter()
            .any(|line| line.starts_with("Imported 25 takes")));
    }

    #[test]
    fn a_recording_that_is_imported_already_says_nothing_new_was_imported() {
        let mut nothing = summary();
        nothing.takes_done = 0;
        nothing.takes_known = 3;
        nothing.bytes_done = ByteSize::new(0);
        let (result, outputs, _) =
            run(
                one_recording(None, "260302_0090"),
                100,
                move |request| match request {
                    RecordingsRequest::StartImportRecording { .. } => {
                        status(ImportStatus::Running(progress(0)))
                    }
                    _ => status(ImportStatus::Finished(nothing.clone())),
                },
            );
        assert_eq!(result.unwrap(), Followed::Finished);
        assert_eq!(
            lines(&outputs).last().map(String::as_str),
            Some("Nothing new to import from DR-40X (3 takes already imported)")
        );
    }

    #[test]
    fn a_take_the_card_does_not_have_is_said_and_is_a_failed_command() {
        let take: TakeName = "260302_0090".parse().unwrap();
        let (result, outputs, _) =
            run(
                one_recording(None, "260302_0090"),
                100,
                move |request| match request {
                    RecordingsRequest::StartImportRecording { .. } => {
                        status(ImportStatus::Running(progress(0)))
                    }
                    _ => status(ImportStatus::Failed {
                        error: ImportError::TakeNotOnCard { take },
                        progress: None,
                    }),
                },
            );
        assert_eq!(result.unwrap(), Followed::Failed);
        assert!(
            lines(&outputs).iter().any(|line| line
                == "Import failed: no take named 260302_0090.wav on the card; name the file of any part of the recording"),
            "{:?}",
            lines(&outputs)
        );
    }

    #[test]
    fn a_stopped_import_of_one_recording_says_to_continue_with_the_same_card_and_take() {
        let mut stopped = progress(0);
        stopped.selection = Some("260302_0090".parse().unwrap());
        let (_, outputs, _) = run(
            one_recording(Some("sda1"), "260302_0090"),
            100,
            move |request| match request {
                RecordingsRequest::StartImportRecording { .. } => {
                    status(ImportStatus::Running(progress(0)))
                }
                _ => status(ImportStatus::Stopped(stopped.clone())),
            },
        );
        assert_eq!(
            lines(&outputs).last().unwrap(),
            "Import stopped after 2 of 25 takes; to continue, run \
             mdma recordings import --device sda1 --take 260302_0090.wav"
        );
    }

    #[test]
    fn status_of_a_stopped_import_of_one_recording_says_to_continue_with_its_take() {
        let mut stopped = progress(0);
        stopped.selection = Some("260302_0090".parse().unwrap());
        let (_, outputs, _) = run(ImportAction::Status, 100, move |_| {
            status(ImportStatus::Stopped(stopped.clone()))
        });
        assert_eq!(
            lines(&outputs),
            ["Import stopped after 2 of 25 takes; to continue, run \
              mdma recordings import --take 260302_0090.wav"]
        );
        // The whole card's is the bare command, as before.
        let (_, outputs, _) = run(ImportAction::Status, 100, |_| {
            status(ImportStatus::Stopped(progress(0)))
        });
        assert_eq!(
            lines(&outputs),
            ["Import stopped after 2 of 25 takes; to continue, run mdma recordings import"]
        );
    }

    #[test]
    fn a_node_that_refuses_the_request_for_one_recording_fails_the_command_and_imports_nothing() {
        // An older node does not know the request: its answer is a refusal, and the CLI shows it
        // and asks for nothing else (above all not for `StartImport`, the whole card).
        let (result, outputs, requests) = run(one_recording(None, "260302_0090"), 100, |_| {
            SourceResponse::Error(source_protocol::SourceError::unsupported(
                "unparseable request: unknown variant `StartImportRecording`",
            ))
        });
        let text = failure_text(result);
        assert!(
            text.contains("unknown variant `StartImportRecording`"),
            "{text}"
        );
        assert_eq!(outputs, vec![]);
        assert_eq!(
            requests,
            [RecordingsRequest::StartImportRecording {
                device: None,
                take: "260302_0090.wav".parse().unwrap(),
            }]
        );
    }

    #[test]
    fn an_import_is_started_with_the_device_named_and_followed_to_its_summary() {
        let polls = Arc::new(AtomicUsize::new(0));
        let seen = Arc::clone(&polls);
        let (result, outputs, requests) = run(
            whole_card(Some("sda1".parse().unwrap())),
            100,
            move |request| match request {
                RecordingsRequest::StartImport { .. } => status(ImportStatus::Running(progress(0))),
                RecordingsRequest::GetImportStatus => {
                    match seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst) {
                        0 => status(ImportStatus::Running(progress(20_000_000))),
                        _ => status(ImportStatus::Finished(summary())),
                    }
                }
                other => panic!("unexpected {other:?}"),
            },
        );
        assert_eq!(result.unwrap(), Followed::Finished);
        assert_eq!(
            requests,
            [
                RecordingsRequest::StartImport {
                    device: Some("sda1".parse().unwrap())
                },
                RecordingsRequest::GetImportStatus,
                RecordingsRequest::GetImportStatus,
            ]
        );
        assert_eq!(
            lines(&outputs),
            [
                "Importing from DR-40X: 25 new takes (52.1 GB), 116 already imported",
                "[ 3/25] 260314_0099.wav  copying 0 bytes / 2.1 GB",
                "[ 3/25] 260314_0099.wav  copying 20 MB / 2.1 GB  10 MB/s  all ~1h26m left",
                "Imported 25 takes (52.1 GB) from DR-40X in 1h58m",
                "116 already imported",
            ]
        );
    }

    #[test]
    fn letting_go_leaves_the_import_running_and_says_how_to_look() {
        let (result, outputs, requests) = run(whole_card(None), 1, |request| match request {
            RecordingsRequest::StartImport { .. } => status(ImportStatus::Running(progress(0))),
            other => panic!("unexpected {other:?}"),
        });
        assert_eq!(result.unwrap(), Followed::Detached);
        assert_eq!(
            requests.len(),
            1,
            "no stop was sent: the import is the node's"
        );
        assert_eq!(
            lines(&outputs).last().map(String::as_str),
            Some("Detached: the import continues on the node; mdma recordings import --status")
        );
        assert_eq!(
            lines(&outputs).last(),
            Some(&detached(&import_command(None)))
        );
    }

    #[test]
    fn every_hint_repeats_the_node_given_on_the_command_line() {
        let node = Some("mdma-stage2.local");
        let command = "mdma --node mdma-stage2.local recordings import";
        // Detached while following.
        let (_, outputs, _) = run_on(node, whole_card(None), 1, |_| {
            status(ImportStatus::Running(progress(0)))
        });
        assert_eq!(
            lines(&outputs).last().unwrap(),
            &format!("Detached: the import continues on the node; {command} --status")
        );
        // --stop, whose answer names --status.
        let (_, outputs, _) = run_on(node, ImportAction::Stop, 100, |_| {
            status(ImportStatus::Running(progress(0)))
        });
        assert!(
            lines(&outputs)[0].ends_with(&format!("; {command} --status")),
            "{:?}",
            lines(&outputs)
        );
        // The line that says how to continue, followed and looked at once.
        let stopped = || status(ImportStatus::Stopped(progress(0)));
        let (_, outputs, _) = run_on(node, whole_card(None), 100, move |_| stopped());
        assert_eq!(
            lines(&outputs).last().unwrap(),
            &format!("Import stopped after 2 of 25 takes; to continue, run {command}")
        );
        let (_, outputs, _) = run_on(node, ImportAction::Status, 100, move |_| stopped());
        assert_eq!(
            lines(&outputs),
            [format!(
                "Import stopped after 2 of 25 takes; to continue, run {command}"
            )]
        );
    }

    #[test]
    fn without_a_node_on_the_command_line_the_hints_are_the_short_form() {
        let (_, outputs, _) = run(ImportAction::Stop, 100, |_| {
            status(ImportStatus::Running(progress(0)))
        });
        assert!(
            lines(&outputs)[0].ends_with("; mdma recordings import --status"),
            "{:?}",
            lines(&outputs)
        );
        let (_, outputs, _) = run(ImportAction::Status, 100, |_| {
            status(ImportStatus::Stopped(progress(0)))
        });
        assert_eq!(
            lines(&outputs),
            ["Import stopped after 2 of 25 takes; to continue, run mdma recordings import"]
        );
    }

    #[test]
    fn a_refusal_from_the_node_is_the_failure_and_says_what_to_do() {
        for (error, text) in [
            (
                ImportError::NoRecorderAttached,
                "no recorder's card is attached",
            ),
            (
                ImportError::SeveralRecordersAttached {
                    devices: vec!["sda1".into(), "sdb1".into()],
                },
                "several recorders' cards are attached (sda1, sdb1); name one with --device",
            ),
            (ImportError::AlreadyRunning, "an import is already running"),
        ] {
            let (result, outputs, _) = run(whole_card(None), 100, {
                let error = error.clone();
                move |_| refusal(error.clone())
            });
            assert_eq!(failure_text(result), text);
            assert_eq!(outputs, vec![], "nothing was said before the refusal");
        }
    }

    #[test]
    fn an_import_that_fails_on_the_node_is_said_and_is_a_failed_command() {
        let (result, outputs, _) = run(whole_card(None), 100, |request| match request {
            RecordingsRequest::StartImport { .. } => status(ImportStatus::Running(progress(0))),
            _ => status(ImportStatus::Failed {
                error: ImportError::CardRemoved,
                progress: Some(progress(1)),
            }),
        });
        assert_eq!(result.unwrap(), Followed::Failed);
        assert!(lines(&outputs)
            .iter()
            .any(|line| line == "Import failed: the card was taken out"));
    }

    #[test]
    fn status_asks_once_and_starts_nothing() {
        let (result, outputs, requests) = run(ImportAction::Status, 100, |request| match request {
            RecordingsRequest::GetImportStatus => status(ImportStatus::Idle),
            other => panic!("unexpected {other:?}"),
        });
        assert_eq!(result.unwrap(), Followed::Finished);
        assert_eq!(requests, [RecordingsRequest::GetImportStatus]);
        assert_eq!(
            lines(&outputs),
            ["No import has run on the node since it started"]
        );
    }

    #[test]
    fn stop_says_what_happens_to_a_copy_and_an_encode_or_that_none_is_running() {
        let (_, outputs, requests) = run(ImportAction::Stop, 100, |_| {
            status(ImportStatus::Running(progress(0)))
        });
        assert_eq!(requests, [RecordingsRequest::StopImport]);
        let said = &lines(&outputs)[0];
        assert!(
            said.starts_with("Stopping: a copy in progress is abandoned"),
            "{said}"
        );
        assert!(said.contains("an encode in progress finishes"), "{said}");
        assert!(!said.contains("after the take it is on"), "{said}");

        let (_, outputs, _) = run(ImportAction::Stop, 100, |_| status(ImportStatus::Idle));
        assert_eq!(lines(&outputs)[0], "No import is running");
    }

    #[test]
    fn the_source_is_found_by_the_recordings_capability_and_none_or_several_is_an_error() {
        let none = crate::test_support::sources_dir();
        let _bandcamp = crate::test_support::fake_source(
            none.path(),
            "bandcamp",
            &[Capability::Purchases],
            SourceResponse::Pong,
        );
        assert_eq!(
            failure_text(
                source_with(&ctx_with_sources(none.path()), Capability::Recordings, None)
                    .map(|_| ())
            ),
            "no source on this node has the 'recordings' capability (is its plugin installed?)"
        );

        let two = crate::test_support::sources_dir();
        for name in ["usb", "stick"] {
            let _ = crate::test_support::fake_source(
                two.path(),
                name,
                &[Capability::Devices, Capability::Recordings],
                SourceResponse::Pong,
            );
        }
        let text = failure_text(
            source_with(&ctx_with_sources(two.path()), Capability::Recordings, None).map(|_| ()),
        );
        assert!(
            text.starts_with("several sources have the 'recordings' capability: "),
            "{text}"
        );
        assert!(text.contains("usb") && text.contains("stick"), "{text}");

        // Whatever it is called, the one that can is the one.
        let one = crate::test_support::sources_dir();
        let _ = crate::test_support::fake_source(
            one.path(),
            "recorders",
            &[Capability::Recordings],
            SourceResponse::Pong,
        );
        let (name, _) =
            source_with(&ctx_with_sources(one.path()), Capability::Recordings, None).unwrap();
        assert_eq!(name.as_str(), "recorders");
    }
}
