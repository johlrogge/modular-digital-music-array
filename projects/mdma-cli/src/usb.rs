//! `mdma usb`: the removable media attached to the node, what a recorder's card holds,
//! registering a medium, importing the music of a drive, and making a medium safe to unplug.
//!
//! `devices` and `show` are read-only. `register` writes a marker to a card that has none.
//! `import` copies a drive's new music into the node's inbox (after a plan, and a yes), holding
//! the node's one job slot while it runs; it writes nothing to the drive. `eject` stops what runs
//! on a medium and unmounts it. The source is found by what it can do (the `Devices` capability,
//! and `Import` for `import`), not by its name.

use crate::args::DryRun;
use crate::ctx::Ctx;
use crate::import_view::with_stdout;
use crate::library::Yes;
use crate::recordings::Pace;
use crate::source::{source_call, source_with};
use crate::stdin::confirm;
use crate::usb_import::{run_with, SourceNode};
use chrono::Duration;
use color_eyre::eyre::eyre;
use color_eyre::Result;
use hicli::{Arg, Choice};
use recorder_import::{Chain, RecorderProfile};
use source_protocol::{Capability, DevicesRequest, DevicesResponse, SourceRequest, SourceResponse};
use std::time::Duration as StdDuration;
use usb_protocol::{
    DeviceDetail, DeviceEntry, DeviceRef, DeviceState, DeviceStatus, DisplayName, PowerOutcome,
    Registration, Role,
};

/// Listing a card mounts it and reads a header per file: slower than a ping.
const USB_TIMEOUT: StdDuration = StdDuration::from_secs(30);

/// A device: its kernel name (`sda1`) or its label (`DR-40X`, any case)
#[derive(Debug, Clone, PartialEq, Eq, Arg)]
#[arg(positional = "DEVICE")]
pub(crate) struct DeviceArg(pub DeviceRef);

impl std::str::FromStr for DeviceArg {
    type Err = usb_protocol::DeviceRefError;

    fn from_str(s: &str) -> std::result::Result<Self, Self::Err> {
        s.parse().map(Self)
    }
}

/// What the medium is a source of
#[derive(Debug, Clone, Copy, PartialEq, Eq, Choice, Arg)]
#[arg(long = "role", metavar = "ROLE")]
pub(crate) enum RoleChoice {
    /// A recorder's card: its takes become recordings
    Recordings,
}

/// Which recorder it is (default: DR-40X, the only one known)
///
/// Decides how the files the recorder split are joined back into recordings.
#[derive(Debug, Clone, PartialEq, Eq, Arg)]
#[arg(long = "profile", metavar = "PROFILE")]
pub(crate) struct ProfileArg(pub Option<RecorderProfile>);

impl RegisterArgs {
    /// The role the arguments ask for.
    fn role(&self) -> Role {
        match self.role {
            RoleChoice::Recordings => {
                Role::recordings(self.profile.0.unwrap_or_else(usb_protocol::dr40x))
            }
        }
    }
}

/// Name to show the medium under (default: its label)
#[derive(Debug, Clone, PartialEq, Eq, Arg)]
#[arg(long = "name", metavar = "NAME")]
pub(crate) struct NameArg(pub Option<DisplayName>);

#[derive(Debug, PartialEq, Arg)]
pub(crate) struct RegisterArgs {
    role: RoleChoice,
    profile: ProfileArg,
    name: NameArg,
    device: DeviceArg,
}

#[derive(Debug, PartialEq, Arg)]
pub(crate) struct ImportArgs {
    dry_run: DryRun,
    yes: Yes,
    device: DeviceArg,
}

/// Ask the source that has the `Devices` capability `request` and read its answer: an error
/// answer is the failure.
pub(crate) fn ask(ctx: &Ctx, request: DevicesRequest) -> Result<DevicesResponse> {
    ask_within(ctx, request, USB_TIMEOUT)
}

/// How long an eject waits for the node: more than the node's worst case, which is its 10 s of
/// waiting for a job to let go of the medium and then the admin service's unmount (which flushes).
const EJECT_TIMEOUT: StdDuration = StdDuration::from_secs(60);

/// [`ask`], waiting up to `timeout` for the answer.
fn ask_within(ctx: &Ctx, request: DevicesRequest, timeout: StdDuration) -> Result<DevicesResponse> {
    let (name, source) = source_with(ctx, Capability::Devices, Some(timeout))?;
    let response = source_call(
        &source,
        &name,
        &SourceRequest::Devices(request),
        |response| match response {
            SourceResponse::Devices(response) => Some(response),
            _ => None,
        },
    )?;
    match response {
        DevicesResponse::Error { error } => Err(eyre!("{error}")),
        response => Ok(response),
    }
}

pub(crate) fn plural(count: usize, noun: &str) -> String {
    let s = if count == 1 { "" } else { "s" };
    format!("{count} {noun}{s}")
}

/// `1h02m10s`, `8m19s`, `42s`: whole seconds.
pub(crate) fn duration_text(duration: Duration) -> String {
    crate::duration::duration_text(
        duration.num_seconds().max(0) as u64,
        crate::duration::Precision::Seconds,
    )
}

/// One line of `devices`: where the medium is and what it is.
pub(crate) fn device_line(entry: &DeviceEntry) -> String {
    let fingerprint = &entry.fingerprint;
    let fs = fingerprint
        .fs
        .as_ref()
        .map_or("unknown filesystem".to_string(), |fs| fs.to_string());
    format!(
        "{:<8} {}  {fs}, {}",
        entry.device.as_str(),
        entry.summary(),
        fingerprint.size
    )
}

/// One line of `show` for one recording: when it started, how long it is, its files. The time is
/// the recorder's own wall clock, as it reads on the recorder.
fn chain_line(chain: &Chain) -> String {
    let first = chain.first();
    let when = chain_when(chain);
    let files = match chain.parts() {
        [only] => only.name.file_name(),
        parts => format!(
            "{} .. {} ({})",
            first.name.file_name(),
            chain.last().name.file_name(),
            plural(parts.len(), "part")
        ),
    };
    format!(
        "  {when}  {:>9}  {files}{}",
        duration_text(chain.duration()),
        chain_notes(chain)
    )
}

/// When a recording started, on the recorder's own clock. An edited first file has no start
/// time: its name still has the day.
pub(crate) fn chain_when(chain: &Chain) -> String {
    let first = chain.first();
    match first.started() {
        Some(started) => started.naive().format("%Y-%m-%d %H:%M").to_string(),
        None => format!("{} --:--", first.name.date),
    }
}

/// What is odd about a recording, as the end of its line: `  [continuation missing, edited]`, or
/// nothing.
pub(crate) fn chain_notes(chain: &Chain) -> String {
    let mut notes = Vec::new();
    if chain.continuation_missing() {
        notes.push("continuation missing");
    }
    if chain.parts().iter().any(|part| part.edited) {
        notes.push("edited");
    }
    if notes.is_empty() {
        String::new()
    } else {
        format!("  [{}]", notes.join(", "))
    }
}

/// The lines of `show`: the medium, then what it holds.
pub(crate) fn show_lines(status: &DeviceStatus) -> Vec<String> {
    let entry = &status.entry;
    let mut lines = vec![entry.summary(), format!("  {}", device_line(entry))];
    if let DeviceState::Unregistered {
        marker: Some(marker),
        ..
    } = &entry.state
    {
        lines.push(format!("  carries the marker {marker}"));
    }
    match &status.detail {
        DeviceDetail::None => {}
        DeviceDetail::ListingFailed { message } => {
            lines.push(format!("  cannot list the card: {message}"));
        }
        DeviceDetail::Recordings { listing } => {
            let files: usize = listing.chains.iter().map(|chain| chain.parts().len()).sum();
            lines.push(format!(
                "  {} in {} ({})",
                plural(listing.chains.len(), "recording"),
                plural(files, "file"),
                listing.profile
            ));
            lines.push(String::new());
            lines.extend(listing.chains.iter().map(chain_line));
            for unreadable in &listing.unreadable {
                lines.push(format!(
                    "  cannot read {}: {}",
                    unreadable.name, unreadable.cause
                ));
            }
        }
    }
    lines
}

/// List the attached removable media
///
/// A medium nobody has registered is offered for registration only; nothing on it is read
/// beyond its marker and layout.
///
/// # Examples
///
/// ```sh
/// mdma usb devices
/// ```
#[hicli::command]
pub(crate) fn devices(ctx: &Ctx) -> Result<()> {
    let DevicesResponse::Devices { devices: entries } = ask(ctx, DevicesRequest::ListDevices)?
    else {
        return Err(eyre!("Unexpected response from the devices source"));
    };
    if entries.is_empty() {
        println!("No removable media attached");
    }
    for entry in &entries {
        println!("{}", device_line(entry));
    }
    Ok(())
}

/// Show a medium and, for a recorder's card, its takes grouped into recordings
///
/// Takes a recorder split at its file size are joined into one recording. Times are the
/// recorder's own clock. Read-only: the card is mounted read-only and only the headers of its
/// files are read.
///
/// # Examples
///
/// ```sh
/// mdma usb show DR-40X
/// ```
#[hicli::command]
pub(crate) fn show(device: DeviceArg, ctx: &Ctx) -> Result<()> {
    let DeviceArg(device) = device;
    let DevicesResponse::DeviceStatus { status } =
        ask(ctx, DevicesRequest::GetDeviceStatus { device })?
    else {
        return Err(eyre!("Unexpected response from the devices source"));
    };
    for line in show_lines(&status) {
        println!("{line}");
    }
    Ok(())
}

/// What `register` says it did.
fn registered_line(registration: &Registration) -> String {
    format!(
        "Registered {} as {} (id {})",
        registration.name, registration.role, registration.id
    )
}

/// Register a medium as a source of recordings
///
/// A card with no marker gets one written (`/.mdma/device.json`), the only write to the card; a
/// card that already carries a valid marker keeps it and nothing is written. The medium is then
/// known by that marker, wherever it is plugged in. Name the medium by its kernel name or its
/// label (a label two cards share needs the kernel name). Unplug and plug it in again to see
/// `mdma usb devices` list it as registered.
///
/// # Examples
///
/// ```sh
/// mdma usb register DR-40X --role recordings
/// mdma usb register sda1 --role recordings --name "Booth recorder"
/// mdma usb register DR-40X --role recordings --profile dr-40x
/// ```
#[hicli::command]
pub(crate) fn register(args: RegisterArgs, ctx: &Ctx) -> Result<()> {
    let role = args.role();
    let RegisterArgs {
        name: NameArg(name),
        device: DeviceArg(device),
        ..
    } = args;
    let request = DevicesRequest::Register { device, role, name };
    let DevicesResponse::Registered { registration } = ask(ctx, request)? else {
        return Err(eyre!("Unexpected response from the devices source"));
    };
    println!("{}", registered_line(&registration));
    Ok(())
}

/// What `eject` says when the medium is safe to remove: whether the node also powered the drive
/// off, left it on the bus on purpose (no fault wording) or could not power it off.
fn ejected_line(name: &str, power: &PowerOutcome) -> String {
    match power {
        PowerOutcome::Done => format!("{name} is ejected and powered off; safe to remove"),
        PowerOutcome::Skipped { .. } => format!("{name} is ejected; safe to remove"),
        PowerOutcome::Failed => {
            format!("{name} is ejected; safe to remove (couldn't power it off)")
        }
    }
}

/// Make a medium safe to unplug
///
/// Stops what runs on the medium (an import of its music is cancelled: nothing half-copied stays,
/// and running the import again continues with a new plan), lets go of every mount, flushes and
/// unmounts it, then powers the drive off (stopping and disconnecting it). It says "ejected and
/// powered off; safe to remove"; for a card reader, or a drive with other partitions still
/// attached, which are left on the bus on purpose, just "ejected; safe to remove"; and when the
/// power-off did not work, "ejected; safe to remove (couldn't power it off)": the medium is
/// unmounted in every case. A job that does not stop in time is reported
/// as busy and nothing is unmounted under it: try again in a moment. Name the medium by its
/// kernel name or its label.
///
/// # Examples
///
/// ```sh
/// mdma usb eject MUSIC
/// mdma usb eject sda1
/// ```
#[hicli::command]
pub(crate) fn eject(device: DeviceArg, ctx: &Ctx) -> Result<()> {
    let DeviceArg(device) = device;
    let DevicesResponse::Ejected { name, power, .. } =
        ask_within(ctx, DevicesRequest::Eject { device }, EJECT_TIMEOUT)?
    else {
        return Err(eyre!("Unexpected response from the devices source"));
    };
    println!("{}", ejected_line(&name, &power));
    Ok(())
}

/// Import the music of a drive into the library
///
/// Plans first and copies nothing: the drive (exFAT, FAT, NTFS or HFS+ and not APFS, which the
/// node cannot read) is mounted read-only, searched for audio files and every file is hashed, which
/// reads the whole drive once (a drive imported before is not read again in full). The plan says
/// what is new, what the library has, and what is left out and why. Then you are asked, and the new
/// files are copied into the inbox under usb/<label>/ and ingested; AIFF is converted to FLAC in
/// the background. Nothing is written to the drive. A drive with several partitions imports its
/// largest data partition (name one, such as sda2, to import another). Ctrl-C stops the import:
/// nothing half-copied stays, and running the command again continues. Use a powered drive or
/// hub: a drive the Pi powers can brown it out. The import holds the node's one job slot, so
/// renders and adoptions wait for it. `mdma usb eject` makes the drive safe to unplug.
///
/// # Examples
///
/// ```sh
/// mdma usb import MUSIC --dry-run
/// mdma usb import MUSIC
/// mdma usb import sda2 --yes
/// ```
#[hicli::command]
pub(crate) fn import(args: ImportArgs, ctx: &Ctx) -> hicli::Outcome<hicli::Success> {
    let ImportArgs {
        dry_run: DryRun(dry_run),
        yes: Yes(yes),
        device: DeviceArg(device),
    } = args;
    let (name, client) = source_with(ctx, Capability::Import, Some(USB_TIMEOUT))?;
    let node = SourceNode { client, name };
    let pace = Pace::new();
    let mut sleeper = pace;
    // Ctrl-C is the import's to take while it is followed; at the question it is the person's.
    let mut question = |prompt: &str| {
        Pace::release_interrupt();
        let answer = confirm(prompt);
        Pace::arm_interrupt();
        answer
    };
    with_stdout(&pace, |out| {
        run_with(
            &node,
            &mut sleeper,
            out,
            &mut question,
            &device,
            dry_run,
            yes,
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{ctx_with_sources, fake_source, help, parses, run_arg, usage_error};
    use chrono::NaiveDateTime;
    use pretty_assertions::assert_eq;
    use recorder_import::riff::testing::DR40X_FORMAT;
    use recorder_import::{
        group_chains, CardFile, CardListing, RecorderProfile, RecorderTime, Unreadable,
    };
    use removable_media::{ByteSize, Filesystem, FsUuid, KernelName, UsbSerial, VolumeLabel};
    use usb_protocol::{DeviceFingerprint, RoleSuggestion};

    fn entry(label: &str) -> DeviceEntry {
        DeviceEntry {
            device: KernelName::new("sda1").unwrap(),
            fingerprint: DeviceFingerprint {
                usb_id: "058f:6335".parse().unwrap(),
                usb_serial: Some(UsbSerial::new("058F63356336")),
                fs: Some(Filesystem::Exfat),
                fs_uuid: Some(FsUuid::new("0123-4567")),
                label: Some(VolumeLabel::new(label)),
                size: ByteSize::new(31_914_983_424),
            },
            state: DeviceState::Unregistered {
                marker: None,
                suggestion: Some(RoleSuggestion::Recordings {
                    profile: RecorderProfile::Dr40x,
                }),
            },
            content: None,
            ejected: false,
        }
    }

    fn reading(text: &str) -> RecorderTime {
        RecorderTime::new(NaiveDateTime::parse_from_str(text, "%Y-%m-%d %H:%M:%S").unwrap())
    }

    /// A take of `audio_seconds`, or a full one, that the recorder stopped at `ended`.
    fn take(name: &str, full: bool, audio_seconds: u64, ended: &str) -> CardFile {
        let data_size = if full {
            RecorderProfile::Dr40x.rules().split_data_size
        } else {
            audio_seconds * 576_000
        };
        CardFile {
            name: RecorderProfile::Dr40x.parse_take_name(name).unwrap(),
            format: DR40X_FORMAT,
            data_size,
            file_len: data_size + 44,
            modified: reading(ended),
            edited: false,
        }
    }

    fn status(files: &[CardFile]) -> DeviceStatus {
        DeviceStatus {
            entry: entry("DR-40X"),
            detail: DeviceDetail::Recordings {
                listing: CardListing {
                    profile: RecorderProfile::Dr40x,
                    chains: group_chains(&RecorderProfile::Dr40x.rules(), files),
                    unreadable: vec![],
                },
            },
        }
    }

    #[test]
    fn a_device_line_names_the_kernel_device_the_state_and_the_filesystem() {
        assert_eq!(
            device_line(&entry("DR-40X")),
            "sda1     DR-40X (unregistered, suggested: recordings)  exfat, 31.9 GB"
        );
    }

    #[test]
    fn durations_are_whole_seconds_in_the_largest_units() {
        for (seconds, text) in [
            (0, "0s"),
            (42, "42s"),
            (499, "8m19s"),
            (3726, "1h02m06s"),
            (4241, "1h10m41s"),
        ] {
            assert_eq!(duration_text(Duration::seconds(seconds)), text);
        }
    }

    #[test]
    fn show_lists_the_card_one_line_per_recording_with_split_takes_joined() {
        // 260302_0090 (full) and 0091 are one recording that ended 23:25:40; 0088 stands alone.
        let lines = show_lines(&status(&[
            take("260302_0088.wav", false, 499, "2026-03-02 22:14:42"),
            take("260302_0090.wav", true, 0, "2026-03-02 23:17:04"),
            take("260302_0091.wav", false, 515, "2026-03-02 23:25:40"),
        ]));
        assert_eq!(
            lines,
            [
                "DR-40X (unregistered, suggested: recordings)",
                "  sda1     DR-40X (unregistered, suggested: recordings)  exfat, 31.9 GB",
                "  2 recordings in 3 files (dr-40x)",
                "",
                "  2026-03-02 22:06      8m19s  260302_0088.wav",
                "  2026-03-02 22:14   1h10m41s  260302_0090.wav .. 260302_0091.wav (2 parts)",
            ]
        );
    }

    #[test]
    fn an_edited_take_has_no_start_time_and_a_chain_cut_short_is_flagged() {
        // 0094 was edited after it was recorded: only its name says when. 0095 continues it.
        let mut edited = take("260309_0094.wav", true, 0, "2026-03-11 22:23:24");
        edited.edited = true;
        let lines = show_lines(&status(&[
            edited,
            take("260310_0095.wav", false, 768, "2026-03-10 00:19:36"),
        ]));
        assert_eq!(
            lines.last().unwrap(),
            "  2026-03-09 --:--   1h14m54s  260309_0094.wav .. 260310_0095.wav (2 parts)  [edited]"
        );

        // A full take with no continuation on the card.
        let lines = show_lines(&status(&[take(
            "260329_0118.wav",
            true,
            0,
            "2026-03-29 12:08:32",
        )]));
        assert_eq!(
            lines.last().unwrap(),
            "  2026-03-29 11:06   1h02m06s  260329_0118.wav  [continuation missing]"
        );
    }

    #[test]
    fn a_listing_that_failed_and_unreadable_files_are_said() {
        let failed = DeviceStatus {
            entry: entry("DR-40X"),
            detail: DeviceDetail::ListingFailed {
                message: "failed to mount sda1: no driver".into(),
            },
        };
        assert_eq!(
            show_lines(&failed)[2],
            "  cannot list the card: failed to mount sda1: no driver"
        );

        let mut listing = status(&[]);
        let DeviceDetail::Recordings { listing: inner } = &mut listing.detail else {
            unreachable!()
        };
        inner.unreadable.push(Unreadable {
            name: "260314_0104.wav".into(),
            cause: "not a RIFF file".into(),
        });
        let lines = show_lines(&listing);
        assert_eq!(lines[2], "  0 recordings in 0 files (dr-40x)");
        assert_eq!(
            lines.last().unwrap(),
            "  cannot read 260314_0104.wav: not a RIFF file"
        );
    }

    #[test]
    fn a_medium_with_no_detail_is_just_described() {
        let status = DeviceStatus {
            entry: entry("HOLIDAY"),
            detail: DeviceDetail::None,
        };
        assert_eq!(show_lines(&status).len(), 2);
    }

    #[test]
    fn a_marker_on_the_medium_is_shown() {
        let mut marked = entry("DR-40X");
        marked.state = DeviceState::Unregistered {
            marker: Some("67e55044-10b1-426f-9247-bb680e5fe0c8".parse().unwrap()),
            suggestion: None,
        };
        let lines = show_lines(&DeviceStatus {
            entry: marked,
            detail: DeviceDetail::None,
        });
        assert_eq!(
            lines[2],
            "  carries the marker 67e55044-10b1-426f-9247-bb680e5fe0c8"
        );
    }

    #[test]
    fn devices_are_asked_of_the_source_that_can_list_them_whatever_it_is_called() {
        let dir = crate::test_support::sources_dir();
        let received = fake_source(
            dir.path(),
            "sticks",
            &[Capability::Devices],
            SourceResponse::Devices(DevicesResponse::Devices {
                devices: vec![entry("DR-40X")],
            }),
        );
        // Another source that cannot, which is never asked for devices.
        let other = fake_source(
            dir.path(),
            "bandcamp",
            &[Capability::Purchases],
            SourceResponse::Pong,
        );
        let answer = ask(&ctx_with_sources(dir.path()), DevicesRequest::ListDevices).unwrap();
        assert_eq!(
            answer,
            DevicesResponse::Devices {
                devices: vec![entry("DR-40X")]
            }
        );
        let request: SourceRequest = serde_json::from_slice(&received.recv().unwrap()).unwrap();
        assert!(matches!(
            request,
            SourceRequest::Devices(DevicesRequest::ListDevices)
        ));
        assert!(other.try_recv().is_err(), "the other source was left alone");
    }

    #[test]
    fn an_answer_that_says_no_such_device_is_the_failure() {
        let dir = crate::test_support::sources_dir();
        let missing: DeviceRef = "nothing".parse().unwrap();
        let _received = fake_source(
            dir.path(),
            "usb",
            &[Capability::Devices],
            SourceResponse::Devices(DevicesResponse::Error {
                error: usb_protocol::DevicesError::NotFound {
                    device: missing.clone(),
                },
            }),
        );
        let failed = ask(
            &ctx_with_sources(dir.path()),
            DevicesRequest::GetDeviceStatus { device: missing },
        );
        assert_eq!(
            crate::test_support::failure_text(failed),
            "no attached device is named nothing"
        );
    }

    #[test]
    fn a_node_where_no_source_lists_devices_says_so() {
        let dir = crate::test_support::sources_dir();
        let _other = fake_source(
            dir.path(),
            "bandcamp",
            &[Capability::Purchases],
            SourceResponse::Pong,
        );
        let failed = ask(&ctx_with_sources(dir.path()), DevicesRequest::ListDevices);
        assert_eq!(
            crate::test_support::failure_text(failed),
            "no source on this node has the 'devices' capability (is its plugin installed?)"
        );
    }

    #[test]
    fn the_device_argument_is_a_kernel_name_or_a_label() {
        for typed in ["sda1", "DR-40X", "dr-40x"] {
            assert_eq!(
                run_arg::<DeviceArg>(&[typed]),
                Ok(DeviceArg(typed.parse().unwrap()))
            );
        }
        assert!(run_arg::<DeviceArg>(&[]).is_err());
        assert!(run_arg::<DeviceArg>(&[""]).is_err());
    }

    #[test]
    fn the_usb_commands_parse() {
        assert_eq!(parses(&["usb", "devices"]), ["usb", "devices"]);
        assert_eq!(parses(&["usb", "show", "DR-40X"]), ["usb", "show"]);
        assert_eq!(
            parses(&["usb", "register", "DR-40X", "--role", "recordings"]),
            ["usb", "register"]
        );
        assert_eq!(
            parses(&[
                "usb",
                "register",
                "sda1",
                "--role",
                "recordings",
                "--name",
                "Booth"
            ]),
            ["usb", "register"]
        );
        usage_error(&["usb", "show"]);
        usage_error(&["usb"]);
    }

    #[test]
    fn registering_needs_a_device_a_role_and_a_good_one() {
        // No role, no device, a role that is not one, a name that is not one.
        usage_error(&["usb", "register", "DR-40X"]);
        usage_error(&["usb", "register", "--role", "recordings"]);
        let error = usage_error(&["usb", "register", "DR-40X", "--role", "recordingz"]);
        assert!(error.contains("recordings"), "{error}");
        let error = usage_error(&[
            "usb",
            "register",
            "DR-40X",
            "--role",
            "recordings",
            "--name",
            " ",
        ]);
        assert!(error.contains("--name"), "{error}");
    }

    #[test]
    fn the_register_arguments_are_read_in_any_order() {
        assert_eq!(
            run_arg::<RegisterArgs>(&["--name", "Booth", "DR-40X", "--role", "recordings"]),
            Ok(RegisterArgs {
                role: RoleChoice::Recordings,
                profile: ProfileArg(None),
                name: NameArg(Some("Booth".parse().unwrap())),
                device: DeviceArg("DR-40X".parse().unwrap()),
            })
        );
        assert_eq!(
            run_arg::<RegisterArgs>(&["sda1", "--role", "recordings"]),
            Ok(RegisterArgs {
                role: RoleChoice::Recordings,
                profile: ProfileArg(None),
                name: NameArg(None),
                device: DeviceArg("sda1".parse().unwrap()),
            })
        );
    }

    fn register_args(profile: Option<RecorderProfile>) -> RegisterArgs {
        RegisterArgs {
            role: RoleChoice::Recordings,
            profile: ProfileArg(profile),
            name: NameArg(None),
            device: DeviceArg("DR-40X".parse().unwrap()),
        }
    }

    #[test]
    fn the_profile_is_read_by_its_name_and_defaults_to_the_dr40x() {
        let with = |words: &[&str]| run_arg::<RegisterArgs>(words).unwrap();
        for typed in ["dr-40x", "DR-40X"] {
            let args = with(&["DR-40X", "--role", "recordings", "--profile", typed]);
            assert_eq!(args.profile, ProfileArg(Some(RecorderProfile::Dr40x)));
            assert_eq!(args.role(), Role::recordings(RecorderProfile::Dr40x));
        }
        let args = with(&["DR-40X", "--role", "recordings"]);
        assert_eq!(args.profile, ProfileArg(None));
        assert_eq!(args.role(), Role::recordings(RecorderProfile::Dr40x));
        let error = usage_error(&[
            "usb",
            "register",
            "DR-40X",
            "--role",
            "recordings",
            "--profile",
            "dr-1",
        ]);
        assert!(error.contains("--profile"), "{error}");
        assert!(error.contains("dr-40x"), "{error}");
    }

    #[test]
    fn every_role_choice_is_the_word_of_the_role_it_stands_for() {
        // The word the user types is the word the role is written with.
        // Add a role here when it gets a choice (a match on `Role` below fails to compile
        // until it has one).
        let every_choice = [RoleChoice::Recordings];
        for choice in every_choice {
            let role = RegisterArgs {
                role: choice,
                ..register_args(None)
            }
            .role();
            match role {
                Role::Recordings { .. } => {}
            }
            assert_eq!(role.to_string().parse::<RoleChoice>(), Ok(choice));
        }
    }

    #[test]
    fn the_usb_help_names_what_it_does() {
        let text = help(&["usb", "show", "--help"]);
        assert!(text.contains("DEVICE"), "{text}");
        assert!(text.contains("mdma usb show DR-40X"), "{text}");
        assert!(help(&["usb", "--help"]).contains("devices"));
        assert!(help(&["usb", "--help"]).contains("register"));
        let text = help(&["usb", "register", "--help"]);
        assert!(text.contains("--role"), "{text}");
        assert!(text.contains("--name"), "{text}");
        assert!(text.contains("--profile"), "{text}");
        assert!(
            text.contains("mdma usb register DR-40X --role recordings"),
            "{text}"
        );
    }

    fn registration(name: &str) -> Registration {
        Registration {
            id: "67e55044-10b1-426f-9247-bb680e5fe0c8".parse().unwrap(),
            name: name.parse().unwrap(),
            role: Role::recordings(RecorderProfile::Dr40x),
            registered_at: "2026-12-01T10:30:00Z".parse().unwrap(),
        }
    }

    #[test]
    fn a_registered_medium_is_listed_with_its_role_and_name() {
        let mut registered = entry("DR-40X");
        registered.state = DeviceState::Registered {
            registration: registration("DR-40X"),
        };
        assert_eq!(
            device_line(&registered),
            "sda1     Recordings: DR-40X (registered)  exfat, 31.9 GB"
        );
    }

    #[test]
    fn registering_says_what_was_registered_and_under_which_id() {
        assert_eq!(
            registered_line(&registration("DR-40X")),
            "Registered DR-40X as recordings (id 67e55044-10b1-426f-9247-bb680e5fe0c8)"
        );
    }

    #[test]
    fn register_asks_the_devices_source_and_gets_the_registration_back() {
        let dir = crate::test_support::sources_dir();
        let received = fake_source(
            dir.path(),
            "usb",
            &[Capability::Devices],
            SourceResponse::Devices(DevicesResponse::Registered {
                registration: registration("Booth"),
            }),
        );
        let ctx = ctx_with_sources(dir.path());
        register(
            RegisterArgs {
                name: NameArg(Some("Booth".parse().unwrap())),
                ..register_args(Some(RecorderProfile::Dr40x))
            },
            &ctx,
        )
        .unwrap();
        let request: SourceRequest = serde_json::from_slice(&received.recv().unwrap()).unwrap();
        let SourceRequest::Devices(request) = request else {
            panic!("expected a Devices request, got {request:?}");
        };
        assert_eq!(
            request,
            DevicesRequest::Register {
                device: "DR-40X".parse().unwrap(),
                role: Role::recordings(RecorderProfile::Dr40x),
                name: Some("Booth".parse().unwrap()),
            }
        );
    }

    #[test]
    fn a_refused_registration_is_the_failure_with_the_reason() {
        let dir = crate::test_support::sources_dir();
        let _received = fake_source(
            dir.path(),
            "usb",
            &[Capability::Devices],
            SourceResponse::Devices(DevicesResponse::Error {
                error: usb_protocol::DevicesError::NotFound {
                    device: "DR-40X".parse().unwrap(),
                },
            }),
        );
        let failed = register(register_args(None), &ctx_with_sources(dir.path()));
        assert_eq!(
            crate::test_support::failure_text(failed),
            "no attached device is named DR-40X"
        );
    }

    #[test]
    fn eject_asks_the_devices_source_and_says_it_is_safe_to_unplug() {
        let dir = crate::test_support::sources_dir();
        let received = fake_source(
            dir.path(),
            "usb",
            &[Capability::Devices],
            SourceResponse::Devices(DevicesResponse::Ejected {
                device: KernelName::new("sda1").unwrap(),
                name: "MUSIC".into(),
                power: PowerOutcome::Done,
            }),
        );
        eject(
            DeviceArg("MUSIC".parse().unwrap()),
            &ctx_with_sources(dir.path()),
        )
        .unwrap();
        let request: SourceRequest = serde_json::from_slice(&received.recv().unwrap()).unwrap();
        let SourceRequest::Devices(request) = request else {
            panic!("expected a Devices request, got {request:?}");
        };
        assert_eq!(
            request,
            DevicesRequest::Eject {
                device: "MUSIC".parse().unwrap()
            }
        );
        assert_eq!(
            ejected_line("MUSIC", &PowerOutcome::Done),
            "MUSIC is ejected and powered off; safe to remove"
        );
        // Left on the bus on purpose: no fault wording.
        assert_eq!(
            ejected_line(
                "MUSIC",
                &PowerOutcome::Skipped {
                    reason: "a card reader".into()
                }
            ),
            "MUSIC is ejected; safe to remove"
        );
        assert_eq!(
            ejected_line("MUSIC", &PowerOutcome::Failed),
            "MUSIC is ejected; safe to remove (couldn't power it off)"
        );
    }

    #[test]
    fn an_eject_that_is_busy_is_the_failure_with_the_reason_and_the_wait_is_longer_than_the_nodes()
    {
        let dir = crate::test_support::sources_dir();
        let _received = fake_source(
            dir.path(),
            "usb",
            &[Capability::Devices],
            SourceResponse::Devices(DevicesResponse::Error {
                error: usb_protocol::DevicesError::Busy {
                    device: KernelName::new("sda1").unwrap(),
                    what: "an import of a drive".into(),
                },
            }),
        );
        let failed = eject(
            DeviceArg("sda1".parse().unwrap()),
            &ctx_with_sources(dir.path()),
        );
        assert_eq!(
            crate::test_support::failure_text(failed),
            "cannot eject sda1 now: an import of a drive is still running; try again in a moment"
        );
    }

    #[test]
    fn an_answer_that_is_not_a_registration_is_unexpected() {
        let dir = crate::test_support::sources_dir();
        let _received = fake_source(
            dir.path(),
            "usb",
            &[Capability::Devices],
            SourceResponse::Devices(DevicesResponse::Devices { devices: vec![] }),
        );
        let failed = register(register_args(None), &ctx_with_sources(dir.path()));
        assert_eq!(
            crate::test_support::failure_text(failed),
            "Unexpected response from the devices source"
        );
    }
}
