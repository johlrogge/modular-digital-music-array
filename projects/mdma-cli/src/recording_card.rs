//! `mdma recordings import --list`, and `--take -`: the recordings on a recorder's card as the
//! lines a person (or a pipe) reads, and the take names that come back in on stdin.
//!
//! The card is listed by the node, the same listing `mdma usb show` prints; the CLI joins it to
//! what the library holds. A recording is told apart by the file names of its parts: the library
//! keeps the name each take had on the recorder (`original_name`), and a recorder's take numbers
//! never repeat, so a name is as good as a key within one recorder. A card of another recorder
//! with the same names would be mistaken for this one, which is why a name is matched and never
//! guessed at: a part the library has no name for counts as not held.

use crate::ctx::Ctx;
use crate::output::library_error;
use crate::usb::{ask, chain_notes, chain_when, duration_text, plural};
use color_eyre::eyre::{bail, eyre};
use color_eyre::Result;
use library_ipc_client::RecordingInfo;
use mdma_client::LibraryBackend;
use recorder_import::{CardListing, Chain};
use recordings_protocol::TakeName;
use serde::Serialize;
use std::collections::HashMap;
use usb_protocol::{
    DeviceDetail, DeviceEntry, DeviceRef, DeviceState, DevicesRequest, DevicesResponse, Role,
};

/// What the library holds of a recording on the card.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Held {
    /// None of its parts: an import would bring it.
    New,
    /// Some of its parts, not all: an import would bring the rest.
    Partial,
    /// Every part.
    Imported,
    /// A part is in the bin (or purged): an import leaves the whole recording alone.
    Binned,
}

impl Held {
    fn word(self) -> &'static str {
        match self {
            Held::New => "new",
            Held::Partial => "partial",
            Held::Imported => "imported",
            Held::Binned => "binned",
        }
    }
}

/// One recording of the card, as `--list` shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct CardRecording {
    /// The file name of its first part, without `.wav`: what `--take` accepts.
    take: String,
    /// When it started on the recorder's own clock (`--:--` when only the day is known).
    started: String,
    /// The file names of its parts, in order.
    parts: Vec<String>,
    duration_seconds: u64,
    continuation_missing: bool,
    status: Held,
}

impl CardRecording {
    /// The line of `--list`: the take first, so that the first column is what `--take` takes.
    pub(crate) fn line(&self, notes: &str) -> String {
        format!(
            "{}  {}  {:<8}  {:>9}  {}{notes}",
            self.take,
            self.started,
            plural(self.parts.len(), "part"),
            duration_text(chrono::Duration::seconds(self.duration_seconds as i64)),
            self.status.word(),
        )
    }
}

/// The names the library holds, from its recordings and its binned ones: a binned part wins.
fn held_names(active: &[RecordingInfo], binned: &[RecordingInfo]) -> HashMap<String, Held> {
    let names = |recordings: &[RecordingInfo], held| {
        recordings
            .iter()
            .flat_map(|recording| &recording.parts)
            .filter_map(|part| part.original_name.clone())
            .map(move |name| (name, held))
            .collect::<Vec<_>>()
    };
    names(active, Held::Imported)
        .into_iter()
        .chain(names(binned, Held::Binned))
        .collect()
}

fn held_of(chain: &Chain, held: &HashMap<String, Held>) -> Held {
    let parts: Vec<Option<Held>> = chain
        .parts()
        .iter()
        .map(|part| held.get(&part.name.file_name()).copied())
        .collect();
    if parts.contains(&Some(Held::Binned)) {
        Held::Binned
    } else if parts.iter().all(Option::is_some) {
        Held::Imported
    } else if parts.iter().any(Option::is_some) {
        Held::Partial
    } else {
        Held::New
    }
}

fn recording_of(chain: &Chain, held: &HashMap<String, Held>) -> CardRecording {
    let file_name = chain.first().name.file_name();
    CardRecording {
        take: file_name
            .strip_suffix(".wav")
            .unwrap_or(&file_name)
            .to_string(),
        started: chain_when(chain),
        parts: chain
            .parts()
            .iter()
            .map(|part| part.name.file_name())
            .collect(),
        duration_seconds: chain.duration().num_seconds().max(0) as u64,
        continuation_missing: chain.continuation_missing(),
        status: held_of(chain, held),
    }
}

/// What `--list` prints: a line a recording, or with `json` the recordings as an array.
pub(crate) fn list_text(
    listing: &CardListing,
    active: &[RecordingInfo],
    binned: &[RecordingInfo],
    json: bool,
) -> Result<String> {
    let held = held_names(active, binned);
    if json {
        let recordings: Vec<CardRecording> = listing
            .chains
            .iter()
            .map(|chain| recording_of(chain, &held))
            .collect();
        return Ok(serde_json::to_string_pretty(&recordings)?);
    }
    if listing.chains.is_empty() {
        return Ok("No recordings on the card".to_string());
    }
    Ok(listing
        .chains
        .iter()
        .map(|chain| recording_of(chain, &held).line(&chain_notes(chain)))
        .collect::<Vec<_>>()
        .join("\n"))
}

/// The card to list when none is named: the one registered recorder's card that is attached, as
/// the import takes it.
fn only_recorder(entries: &[DeviceEntry]) -> Result<DeviceRef> {
    let recorders: Vec<&DeviceEntry> = entries
        .iter()
        .filter(|entry| !entry.ejected)
        .filter(|entry| match &entry.state {
            DeviceState::Registered { registration } => match registration.role {
                Role::Recordings { .. } => true,
            },
            _ => false,
        })
        .collect();
    match recorders.as_slice() {
        [only] => Ok(DeviceRef::Kernel(only.device.clone())),
        [] => Err(eyre!(
            "no registered recorder's card is attached; name the card with --device"
        )),
        several => Err(eyre!(
            "more than one recorder's card is attached ({}); name one with --device",
            several
                .iter()
                .map(|entry| entry.device.to_string())
                .collect::<Vec<_>>()
                .join(", ")
        )),
    }
}

/// The lines (or JSON) of `--list` for `device` (default: the one registered recorder's card).
pub(crate) fn list(ctx: &Ctx, device: Option<DeviceRef>, json: bool) -> Result<String> {
    let device = match device {
        Some(device) => device,
        None => match ask(ctx, DevicesRequest::ListDevices)? {
            DevicesResponse::Devices { devices } => only_recorder(&devices)?,
            _ => return Err(eyre!("Unexpected response from the devices source")),
        },
    };
    let DevicesResponse::DeviceStatus { status } =
        ask(ctx, DevicesRequest::GetDeviceStatus { device })?
    else {
        bail!("Unexpected response from the devices source");
    };
    let listing = match status.detail {
        DeviceDetail::Recordings { listing } => listing,
        DeviceDetail::ListingFailed { message } => {
            return Err(eyre!("cannot list the card: {message}"))
        }
        DeviceDetail::None => {
            let name = status.entry.name();
            return Err(eyre!(
                "{name} is not a recorder's card; register it with `mdma usb register {name} --role recordings`"
            ));
        }
    };
    let library: LibraryBackend = ctx.node().library()?;
    let active = library.list_recordings().map_err(library_error)?;
    let binned = library.list_binned_recordings().map_err(library_error)?;
    list_text(&listing, &active, &binned, json)
}

/// The usage line printed when stdin holds no take names.
const PIPE_USAGE: &str =
    "Usage: mdma recordings import --list | grep new | mdma recordings import --take -";

/// The takes named in `text`, one per line, in order and without repeats. The first
/// whitespace-separated column of a line is the take (so `--list`'s output goes straight in);
/// blank lines are skipped. Names nothing: an error.
pub(crate) fn takes_in(text: &str) -> Result<Vec<TakeName>> {
    let mut takes: Vec<TakeName> = Vec::new();
    for (number, line) in text.lines().enumerate() {
        let Some(word) = line.split_whitespace().next() else {
            continue;
        };
        let take: TakeName = word
            .parse()
            .map_err(|e| eyre!("stdin line {}: {e}", number + 1))?;
        if !takes.contains(&take) {
            takes.push(take);
        }
    }
    if takes.is_empty() {
        bail!("No take names on stdin.\n{PIPE_USAGE}");
    }
    Ok(takes)
}

/// The takes on stdin. The caller has resolved the node first (which may ask the person
/// something).
pub(crate) fn takes_from_stdin() -> Result<Vec<TakeName>> {
    takes_in(&crate::stdin::read_stdin_to_string()?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::failure_text;
    use chrono::NaiveDateTime;
    use pretty_assertions::assert_eq;
    use recorder_import::riff::testing::DR40X_FORMAT;
    use recorder_import::{group_chains, CardFile, RecorderProfile, RecorderTime};
    use removable_media::{ByteSize, Filesystem, FsUuid, KernelName, UsbSerial, VolumeLabel};
    use usb_protocol::{DeviceFingerprint, Registration};

    fn reading(text: &str) -> RecorderTime {
        RecorderTime::new(NaiveDateTime::parse_from_str(text, "%Y-%m-%d %H:%M:%S").unwrap())
    }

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

    /// 0090 and 0091 are one recording (a full take and its end); 0092 stands alone.
    fn listing() -> CardListing {
        CardListing {
            profile: RecorderProfile::Dr40x,
            chains: group_chains(
                &RecorderProfile::Dr40x.rules(),
                &[
                    take("260302_0090.wav", true, 0, "2026-03-02 22:17:04"),
                    take("260302_0091.wav", false, 600, "2026-03-02 22:27:04"),
                    take("260303_0092.wav", false, 2465, "2026-03-03 19:43:05"),
                ],
            ),
            unreadable: vec![],
        }
    }

    /// A recording of the library that has parts with these original names.
    fn recording(names: &[&str]) -> RecordingInfo {
        let parts: Vec<_> = names
            .iter()
            .enumerate()
            .map(|(i, name)| {
                serde_json::json!({
                    "take": format!("sha256:{:064x}", i + 1),
                    "original_name": name,
                })
            })
            .collect();
        serde_json::from_value(serde_json::json!({
            "id": "1b2c3d4e-5f60-4718-8293-a4b5c6d7e8f9",
            "recorded": null,
            "origin": null,
            "parts": parts,
            "duration_ms": null,
            "continuation_missing": false,
        }))
        .unwrap()
    }

    #[test]
    fn a_line_starts_with_the_take_that_import_takes_and_ends_with_what_the_library_holds() {
        let text = list_text(
            &listing(),
            &[recording(&["260302_0090.wav", "260302_0091.wav"])],
            &[],
            false,
        )
        .unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(
            lines,
            [
                "260302_0090  2026-03-02 21:14  2 parts    1h12m06s  imported",
                "260303_0092  2026-03-03 19:02  1 part       41m05s  new",
            ]
        );
        // The first column is a take name, with the extension left off.
        for line in lines {
            let first = line.split_whitespace().next().unwrap();
            assert!(first.parse::<TakeName>().is_ok(), "{first}");
        }
    }

    #[test]
    fn a_recording_with_some_parts_held_is_partial_and_a_binned_one_is_binned() {
        let text = list_text(
            &listing(),
            &[recording(&["260302_0090.wav"])],
            &[recording(&["260303_0092.wav"])],
            false,
        )
        .unwrap();
        let statuses: Vec<&str> = text
            .lines()
            .map(|line| line.split_whitespace().last().unwrap())
            .collect();
        assert_eq!(statuses, ["partial", "binned"]);
    }

    #[test]
    fn a_part_the_library_has_no_name_for_does_not_count_as_held() {
        let nameless: RecordingInfo = serde_json::from_value(serde_json::json!({
            "id": "1b2c3d4e-5f60-4718-8293-a4b5c6d7e8f9",
            "recorded": null,
            "origin": null,
            "parts": [{"take": format!("sha256:{:064x}", 1)}],
            "duration_ms": null,
            "continuation_missing": false,
        }))
        .unwrap();
        let text = list_text(&listing(), &[nameless], &[], false).unwrap();
        assert!(text.lines().all(|line| line.ends_with("new")), "{text}");
    }

    #[test]
    fn a_card_cut_short_says_so_after_the_status() {
        let cut = CardListing {
            chains: group_chains(
                &RecorderProfile::Dr40x.rules(),
                &[take("260329_0118.wav", true, 0, "2026-03-29 12:08:32")],
            ),
            ..listing()
        };
        assert_eq!(
            list_text(&cut, &[], &[], false).unwrap(),
            "260329_0118  2026-03-29 11:06  1 part     1h02m06s  new  [continuation missing]"
        );
    }

    #[test]
    fn an_empty_card_says_so() {
        let empty = CardListing {
            chains: vec![],
            ..listing()
        };
        assert_eq!(
            list_text(&empty, &[], &[], false).unwrap(),
            "No recordings on the card"
        );
    }

    #[test]
    fn json_is_an_array_with_the_take_the_parts_and_the_status() {
        let text = list_text(
            &listing(),
            &[recording(&["260302_0090.wav", "260302_0091.wav"])],
            &[],
            true,
        )
        .unwrap();
        let json: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(
            json,
            serde_json::json!([
                {
                    "take": "260302_0090",
                    "started": "2026-03-02 21:14",
                    "parts": ["260302_0090.wav", "260302_0091.wav"],
                    "duration_seconds": 4326,
                    "continuation_missing": false,
                    "status": "imported",
                },
                {
                    "take": "260303_0092",
                    "started": "2026-03-03 19:02",
                    "parts": ["260303_0092.wav"],
                    "duration_seconds": 2465,
                    "continuation_missing": false,
                    "status": "new",
                },
            ])
        );
    }

    #[test]
    fn stdin_names_the_takes_by_the_first_column_and_skips_blank_lines() {
        let takes = takes_in(
            "260302_0090  2026-03-02 21:17  2 parts  1h02m06s  new\n\
             \n   \n\
             260303_0092.wav\n\
             \t260304_0100 trailing words\n",
        )
        .unwrap();
        assert_eq!(
            takes,
            [
                "260302_0090".parse::<TakeName>().unwrap(),
                "260303_0092".parse().unwrap(),
                "260304_0100".parse().unwrap(),
            ]
        );
    }

    #[test]
    fn a_take_named_twice_is_imported_once_in_the_order_first_seen() {
        let takes = takes_in("260302_0090\n260303_0092\n260302_0090.wav\n").unwrap();
        assert_eq!(takes.len(), 2);
        assert_eq!(takes[0].to_string(), "260302_0090.wav");
    }

    #[test]
    fn stdin_with_no_take_is_an_error_that_shows_the_pipe() {
        for empty in ["", "\n\n  \n"] {
            assert_eq!(
                failure_text(takes_in(empty)),
                format!("No take names on stdin.\n{PIPE_USAGE}")
            );
        }
    }

    #[test]
    fn a_line_that_is_not_a_take_says_which_line() {
        let message = failure_text(takes_in("260302_0090\nnope  new\n"));
        assert!(message.starts_with("stdin line 2: "), "{message}");
        assert!(message.contains("is not a take name"), "{message}");
    }

    fn entry(device: &str, registered: bool, ejected: bool) -> DeviceEntry {
        let state = if registered {
            DeviceState::Registered {
                registration: Registration {
                    id: "5b1ce000-0000-4000-8000-000020261201".parse().unwrap(),
                    name: "DR-40X".parse().unwrap(),
                    role: Role::recordings(RecorderProfile::Dr40x),
                    registered_at: "2026-12-01T10:00:00Z".parse().unwrap(),
                },
            }
        } else {
            DeviceState::Unregistered {
                marker: None,
                suggestion: None,
            }
        };
        DeviceEntry {
            device: KernelName::new(device).unwrap(),
            fingerprint: DeviceFingerprint {
                usb_id: "058f:6335".parse().unwrap(),
                usb_serial: Some(UsbSerial::new("058F63356336")),
                fs: Some(Filesystem::Exfat),
                fs_uuid: Some(FsUuid::new("0123-4567")),
                label: Some(VolumeLabel::new("DR-40X")),
                size: ByteSize::new(31_914_983_424),
            },
            state,
            content: None,
            ejected,
        }
    }

    #[test]
    fn without_a_device_the_one_registered_card_that_is_attached_is_listed() {
        let entries = [
            entry("sda1", false, false),
            entry("sdb1", true, false),
            entry("sdc1", true, true),
        ];
        assert_eq!(
            only_recorder(&entries).unwrap(),
            DeviceRef::Kernel(KernelName::new("sdb1").unwrap())
        );
        assert_eq!(
            failure_text(only_recorder(&entries[..1])),
            "no registered recorder's card is attached; name the card with --device"
        );
        assert_eq!(
            failure_text(only_recorder(&[
                entry("sda1", true, false),
                entry("sdb1", true, false)
            ])),
            "more than one recorder's card is attached (sda1, sdb1); name one with --device"
        );
    }
}
