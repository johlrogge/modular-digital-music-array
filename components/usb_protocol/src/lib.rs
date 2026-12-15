//! The device half of the USB source's protocol (ADR-039 §2, §4.3): which media are attached,
//! what each is, what a recorder card holds, and how a medium is registered (slice U2).
//!
//! A medium is acted on only when it is [`DeviceState::Registered`]. `Rebind`, `Forget` and
//! `MakeDistinct` come later.

mod import;
mod rekordbox;

pub use rekordbox::{
    BucketCounts, BucketKind, KindCount, LibraryMatch, Page, PlanKind, PlanRows, PlanSection,
    PlaylistRow, RekordboxPlanSummary, TrackRow, TrackState, UnlistedAudioRow, MAX_PAGE,
};

pub use import::{
    FileFailure, ImportPhase, ImportPlan, ImportProgress, ImportRefusal, ImportRequest,
    ImportResponse, ImportSummary, JobFailure, PlanId, Skipped, Tally, UsbImportStatus, MAX_LISTED,
};

use chrono::{DateTime, Utc};
use recorder_import::{CardListing, RecorderProfile};
use removable_media::{
    ByteSize, Filesystem, FsUuid, KernelName, RemovableDevice, UsbId, UsbSerial, VolumeLabel,
};
use serde::{Deserialize, Serialize};
use std::fmt;
use std::str::FromStr;
use thiserror::Error;
use uuid::Uuid;

/// The identity of a registered medium: written to `/.mdma/device.json` at registration, the
/// only thing on a medium that identifies it (ADR-039 §2.2). Nothing else does: labels collide by
/// design and the recorder writes one filesystem UUID to every card it formats.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct DeviceId(Uuid);

impl DeviceId {
    pub fn new(id: Uuid) -> Self {
        Self(id)
    }

    pub fn uuid(&self) -> Uuid {
        self.0
    }
}

/// The device a take was imported from, as the recordings facts name it (the same UUID).
impl From<DeviceId> for recordings_facts::SourceDevice {
    fn from(id: DeviceId) -> Self {
        Self::new(id.0)
    }
}

impl FromStr for DeviceId {
    type Err = uuid::Error;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        s.parse().map(Self)
    }
}

impl fmt::Display for DeviceId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0.hyphenated())
    }
}

/// What can be told about a medium without trusting it: for display and suggestions, never
/// identity.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceFingerprint {
    pub usb_id: UsbId,
    pub usb_serial: Option<UsbSerial>,
    pub fs: Option<Filesystem>,
    pub fs_uuid: Option<FsUuid>,
    pub label: Option<VolumeLabel>,
    pub size: ByteSize,
}

impl From<&RemovableDevice> for DeviceFingerprint {
    fn from(device: &RemovableDevice) -> Self {
        Self {
            usb_id: device.usb_id,
            usb_serial: device.usb_serial.clone(),
            fs: device.fs.clone(),
            fs_uuid: device.uuid.clone(),
            label: device.label.clone(),
            size: device.size,
        }
    }
}

/// What a medium looks like it could be registered as. A suggestion only: it never acts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "role", rename_all = "snake_case")]
pub enum RoleSuggestion {
    /// A recorder's card, by its label and layout.
    Recordings { profile: RecorderProfile },
}

impl fmt::Display for RoleSuggestion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RoleSuggestion::Recordings { .. } => f.write_str("recordings"),
        }
    }
}

/// What a registered medium is a source of (ADR-039 §2.5). Closed: the project dispatches on it
/// with a `match`. Tagged `role`, so that a role can gain fields without changing what is already
/// written.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "role", rename_all = "snake_case")]
pub enum Role {
    /// A recorder's card: its takes become recordings. The profile says which recorder, so how
    /// its split files are joined. A marker registered before the profile was written
    /// (`{"role":"recordings"}`) is a DR-40X, the only recorder there was; the profile is always
    /// written out.
    Recordings {
        #[serde(default = "dr40x")]
        profile: RecorderProfile,
    },
}

/// The profile of a recordings registration that names none.
pub fn dr40x() -> RecorderProfile {
    RecorderProfile::Dr40x
}

impl Role {
    /// A recorder's card, of `profile`.
    pub fn recordings(profile: RecorderProfile) -> Self {
        Role::Recordings { profile }
    }

    /// The role as it starts a line: `Recordings`.
    pub fn title(&self) -> &'static str {
        match self {
            Role::Recordings { .. } => "Recordings",
        }
    }
}

impl fmt::Display for Role {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Role::Recordings { .. } => f.write_str("recordings"),
        }
    }
}

/// The longest display name accepted.
const MAX_DISPLAY_NAME: usize = 64;

/// Why a string is not a display name.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("a name cannot be empty, longer than {MAX_DISPLAY_NAME} characters, have spaces at either end or contain control characters")]
pub struct DisplayNameError;

/// The name a registered medium is shown under (`Recordings: DR-40X`). A person's word for it,
/// never identity.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct DisplayName(String);

impl DisplayName {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl FromStr for DisplayName {
    type Err = DisplayNameError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        if s.is_empty()
            || s.chars().count() > MAX_DISPLAY_NAME
            || s.trim() != s
            || s.chars().any(char::is_control)
        {
            return Err(DisplayNameError);
        }
        Ok(Self(s.to_string()))
    }
}

impl TryFrom<String> for DisplayName {
    type Error = DisplayNameError;

    fn try_from(text: String) -> Result<Self, Self::Error> {
        text.parse()
    }
}

impl From<DisplayName> for String {
    fn from(name: DisplayName) -> Self {
        name.0
    }
}

/// A kernel name is short, lower-case letters and digits: always a valid name.
impl From<&KernelName> for DisplayName {
    fn from(device: &KernelName) -> Self {
        Self(device.to_string())
    }
}

impl fmt::Display for DisplayName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// One entry of the device registry (ADR-039 §2.5): a medium, by the id its marker carries, and
/// what it is a source of.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Registration {
    pub id: DeviceId,
    pub name: DisplayName,
    #[serde(flatten)]
    pub role: Role,
    pub registered_at: DateTime<Utc>,
}

/// Why a medium could not be identified.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Error)]
#[serde(tag = "cause", rename_all = "snake_case")]
pub enum UnreadableCause {
    #[error("no medium")]
    NoMedium,
    #[error("filesystem {} is not supported (only vfat and exfat)", .filesystem.as_ref().map_or("unknown".to_string(), |fs| fs.to_string()))]
    UnsupportedFilesystem { filesystem: Option<Filesystem> },
    #[error("{message}")]
    Failed { message: String },
}

/// What mdma-usb made of an attached medium.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum DeviceState {
    /// The medium carries the marker of a registration: the role's actions may run.
    Registered { registration: Registration },
    /// Not registered, so only offered for registration. `marker` is the id a previous
    /// registration left on the medium, when it carries one that can be read: registering the
    /// medium adopts it.
    Unregistered {
        marker: Option<DeviceId>,
        suggestion: Option<RoleSuggestion>,
    },
    /// Two attached media carry the same id (a `dd` clone): neither is acted on.
    Conflict { id: DeviceId },
    Unreadable {
        #[serde(flatten)]
        cause: UnreadableCause,
    },
}

/// What a medium holds that is not a role to register it for (ADR-057): seen by looking at its
/// layout, read-only, and never written to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MediumContent {
    /// A stick rekordbox exported (`PIONEER/rekordbox/export.pdb`). It is a source to import
    /// from, never registered: no marker is written to it.
    RekordboxStick,
}

impl MediumContent {
    /// Whether a medium holding this is never registered (nothing is written to it).
    pub fn refuses_registration(self) -> bool {
        match self {
            MediumContent::RekordboxStick => true,
        }
    }
}

impl fmt::Display for MediumContent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            MediumContent::RekordboxStick => f.write_str("a rekordbox stick"),
        }
    }
}

/// One attached medium.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceEntry {
    pub device: KernelName,
    pub fingerprint: DeviceFingerprint,
    pub state: DeviceState,
    /// What the medium holds, when it is recognised as something that is not registered. Absent
    /// in an answer of an older node (then `None`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content: Option<MediumContent>,
    /// The medium was ejected and is still in: it is safe to unplug, and nothing is mounted from it
    /// until it is out and in again. Absent in an answer of an older node (then `false`).
    #[serde(default)]
    pub ejected: bool,
}

impl DeviceEntry {
    /// The name a person knows it by: its label, else its kernel name.
    pub fn name(&self) -> String {
        self.fingerprint
            .label
            .as_ref()
            .map_or_else(|| self.device.to_string(), |label| label.to_string())
    }

    /// One line: `DR-40X (unregistered, suggested: recordings)`, or for a registered medium
    /// `Recordings: DR-40X (registered)`.
    pub fn summary(&self) -> String {
        if let (Some(content), DeviceState::Unregistered { .. }) = (self.content, &self.state) {
            return format!("{} ({content}, not registered)", self.name());
        }
        let state = match &self.state {
            DeviceState::Registered { registration } => {
                let content = self
                    .content
                    .map_or(String::new(), |content| format!(", {content}"));
                return format!(
                    "{}: {} (registered{content})",
                    registration.role.title(),
                    registration.name
                );
            }
            DeviceState::Conflict { id } => {
                format!("conflict: another attached medium carries the id {id}")
            }
            DeviceState::Unregistered {
                suggestion: Some(suggestion),
                ..
            } => format!("unregistered, suggested: {suggestion}"),
            DeviceState::Unregistered {
                suggestion: None, ..
            } => "unregistered".to_string(),
            DeviceState::Unreadable { cause } => format!("unreadable: {cause}"),
        };
        format!("{} ({state})", self.name())
    }
}

/// Why a string is not a device reference.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("a device is named by its kernel name or its label, which cannot be empty, have spaces at either end or contain control characters")]
pub struct DeviceRefError;

/// What a person typed to name a device: a kernel name (`sda1`) or a label (`DR-40X`). On the
/// wire it is the text, read back the same way: a kernel name if it is one, else a label.
///
/// Either matches an attached medium by its kernel name, or by its label without regard to case
/// (a label that looks like a kernel name, `usb`, is still found), and must match exactly one
/// medium (ADR-019 §2).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub enum DeviceRef {
    Kernel(KernelName),
    Label(VolumeLabel),
}

impl DeviceRef {
    pub fn as_str(&self) -> &str {
        match self {
            DeviceRef::Kernel(name) => name.as_str(),
            DeviceRef::Label(label) => label.as_str(),
        }
    }

    fn names(&self, entry: &DeviceEntry) -> bool {
        let text = self.as_str();
        let by_label = entry
            .fingerprint
            .label
            .as_ref()
            .is_some_and(|label| label.as_str().eq_ignore_ascii_case(text));
        match self {
            DeviceRef::Kernel(name) => &entry.device == name || by_label,
            DeviceRef::Label(_) => by_label,
        }
    }
}

impl FromStr for DeviceRef {
    type Err = DeviceRefError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match KernelName::new(s) {
            Ok(name) => Ok(DeviceRef::Kernel(name)),
            Err(_) => VolumeLabel::parse(s)
                .map(DeviceRef::Label)
                .map_err(|_| DeviceRefError),
        }
    }
}

impl TryFrom<String> for DeviceRef {
    type Error = DeviceRefError;

    fn try_from(text: String) -> Result<Self, Self::Error> {
        text.parse()
    }
}

impl From<DeviceRef> for String {
    fn from(device: DeviceRef) -> Self {
        device.as_str().to_string()
    }
}

impl fmt::Display for DeviceRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Why a request about devices was not answered.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Error)]
#[serde(tag = "error", rename_all = "snake_case")]
pub enum DevicesError {
    #[error("no attached device is named {device}")]
    NotFound { device: DeviceRef },
    #[error(
        "{device} names more than one attached device ({}); use a kernel name",
        .candidates.iter().map(|c| c.as_str()).collect::<Vec<_>>().join(", ")
    )]
    Ambiguous {
        device: DeviceRef,
        candidates: Vec<KernelName>,
    },
    #[error("{device} cannot be registered: {cause}")]
    Unreadable {
        device: KernelName,
        cause: UnreadableCause,
    },
    #[error("{device} carries the id {id}, which another attached medium carries too; take one of them out")]
    Conflict { device: KernelName, id: DeviceId },
    #[error(
        "{device} is already registered as {role} ({name}, id {id}), not as the role asked for"
    )]
    AlreadyRegistered {
        device: KernelName,
        id: DeviceId,
        name: DisplayName,
        role: Role,
    },
    /// The medium is not something that is registered (a rekordbox stick): nothing was written.
    #[error("{device} is {content} and is not registered: nothing is ever written to it")]
    NotRegistrable {
        device: KernelName,
        content: MediumContent,
    },
    #[error("cannot write the marker to {device}: {message}")]
    MarkerNotWritten { device: KernelName, message: String },
    #[error("cannot save the registry: {message}")]
    RegistryNotSaved { message: String },
    /// A job on the medium would not stop in time: nothing was unmounted under it.
    #[error("cannot eject {device} now: {what} is still running; try again in a moment")]
    Busy { device: KernelName, what: String },
    #[error("cannot eject {device}: {message}")]
    EjectFailed { device: KernelName, message: String },
}

/// The one attached medium `device` names, or why none does.
pub fn resolve<'a>(
    entries: &'a [DeviceEntry],
    device: &DeviceRef,
) -> Result<&'a DeviceEntry, DevicesError> {
    let mut named = entries.iter().filter(|entry| device.names(entry));
    match (named.next(), named.next()) {
        (Some(entry), None) => Ok(entry),
        (None, _) => Err(DevicesError::NotFound {
            device: device.clone(),
        }),
        (Some(first), Some(second)) => Err(DevicesError::Ambiguous {
            device: device.clone(),
            candidates: [first, second]
                .into_iter()
                .chain(named)
                .map(|entry| entry.device.clone())
                .collect(),
        }),
    }
}

/// Requests about devices (`SourceRequest::Devices`). Tagged `op`: the envelope it travels in is
/// already tagged `type`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op")]
pub enum DevicesRequest {
    /// Every attached medium. Answer with `DevicesResponse::Devices`.
    ListDevices,
    /// One medium, and what it holds when it looks like a recorder's card (listed read-only,
    /// taking the card's chunk headers and nothing else). Answer with
    /// `DevicesResponse::DeviceStatus`.
    GetDeviceStatus { device: DeviceRef },
    /// Register one attached medium as a source of `role` (ADR-039 §2.4). A medium without a
    /// marker gets one written; a medium that carries a valid marker keeps it and nothing is
    /// written to it. `name` defaults to the medium's label. Answer with
    /// `DevicesResponse::Registered`.
    Register {
        device: DeviceRef,
        #[serde(flatten)]
        role: Role,
        #[serde(default)]
        name: Option<DisplayName>,
    },
    /// Make one medium safe to unplug (ADR-039 §1): stop what runs on it (an import is cancelled,
    /// and resumes as a new plan later), release every mount of it, flush and unmount. Answer
    /// with `DevicesResponse::Ejected`, or `DevicesError::Busy` if a job would not stop. Once
    /// everything on the drive is unmounted it is powered off too, if it can be (`power`).
    Eject { device: DeviceRef },
}

/// What became of powering a drive off after it was ejected.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(tag = "result", rename_all = "snake_case")]
pub enum PowerOutcome {
    /// The drive was stopped and disconnected: it is gone from the system until plugged in again.
    Done,
    /// Not tried, for a reason that is no fault: a card reader (it stays on the bus for the next
    /// card), a drive with other partitions still attached, another slot of the reader in use.
    Skipped { reason: String },
    /// It was tried (or could not be asked) and did not work.
    #[default]
    Failed,
}

/// What a medium holds, as far as the suggestion tells how to look.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "detail", rename_all = "snake_case")]
pub enum DeviceDetail {
    /// Nothing to list: the medium has no suggested role, or cannot be read.
    None,
    /// A recorder's card, with its takes joined into recordings.
    Recordings { listing: CardListing },
    /// A recorder's card whose listing failed.
    ListingFailed { message: String },
}

/// One medium and its detail.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceStatus {
    pub entry: DeviceEntry,
    #[serde(flatten)]
    pub detail: DeviceDetail,
}

/// Answers to a [`DevicesRequest`], tagged `op` like it: the answer to `ListDevices` is
/// `Devices`, the answer to `GetDeviceStatus` is `DeviceStatus`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op")]
pub enum DevicesResponse {
    Devices {
        devices: Vec<DeviceEntry>,
    },
    DeviceStatus {
        status: DeviceStatus,
    },
    /// The registration that now holds (the answer to `Register`).
    Registered {
        registration: Registration,
    },
    /// The medium is unmounted and flushed: safe to unplug. `name` is what the person knows it by
    /// (its label, else the kernel name). `power` says what became of powering the drive off: it
    /// is just as safe to unplug whatever it says. An answer of a node from before power-off has
    /// none: `Failed`.
    Ejected {
        device: KernelName,
        name: String,
        #[serde(default)]
        power: PowerOutcome,
    },
    Error {
        error: DevicesError,
    },
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn a_device_id_is_the_same_uuid_as_a_source_device() {
        let id: DeviceId = "5b1ce000-0000-4000-8000-000020261201".parse().unwrap();
        let source = recordings_facts::SourceDevice::from(id);
        assert_eq!(source.uuid(), id.uuid());
    }

    pub(crate) fn entry(device: &str, label: Option<&str>, state: DeviceState) -> DeviceEntry {
        DeviceEntry {
            device: KernelName::new(device).unwrap(),
            fingerprint: DeviceFingerprint {
                usb_id: "058f:6335".parse().unwrap(),
                usb_serial: Some(UsbSerial::new("058F63356336")),
                fs: Some(Filesystem::Exfat),
                fs_uuid: Some(FsUuid::new("0123-4567")),
                label: label.map(VolumeLabel::new),
                size: ByteSize::new(31_914_983_424),
            },
            state,
            content: None,
            ejected: false,
        }
    }

    #[test]
    fn an_entry_of_an_older_node_has_no_content_and_a_stick_says_what_it_holds() {
        let mut json = serde_json::to_value(entry("sda1", Some("MUSIC"), suggested())).unwrap();
        assert!(json.get("content").is_none());
        let read: DeviceEntry = serde_json::from_value(json.clone()).unwrap();
        assert_eq!(read.content, None);
        json["content"] = serde_json::json!("rekordbox_stick");
        let read: DeviceEntry = serde_json::from_value(json).unwrap();
        assert_eq!(read.content, Some(MediumContent::RekordboxStick));
        assert_eq!(
            serde_json::to_value(&read).unwrap()["content"],
            "rekordbox_stick"
        );
    }

    #[test]
    fn a_summary_says_what_a_medium_holds() {
        let mut stick = entry("sdb1", Some("CDJ"), suggested());
        stick.content = Some(MediumContent::RekordboxStick);
        assert_eq!(stick.summary(), "CDJ (a rekordbox stick, not registered)");
        assert!(MediumContent::RekordboxStick.refuses_registration());
        let mut registered = entry(
            "sda1",
            Some("DR-40X"),
            DeviceState::Registered {
                registration: registration("DR-40X"),
            },
        );
        registered.content = Some(MediumContent::RekordboxStick);
        assert_eq!(
            registered.summary(),
            "Recordings: DR-40X (registered, a rekordbox stick)"
        );
    }

    #[test]
    fn registering_a_rekordbox_stick_is_a_typed_refusal_that_roundtrips() {
        let error = DevicesError::NotRegistrable {
            device: KernelName::new("sda1").unwrap(),
            content: MediumContent::RekordboxStick,
        };
        assert_eq!(
            error.to_string(),
            "sda1 is a rekordbox stick and is not registered: nothing is ever written to it"
        );
        let json = serde_json::to_string(&error).unwrap();
        assert_eq!(serde_json::from_str::<DevicesError>(&json).unwrap(), error);
    }

    #[test]
    fn an_entry_of_an_older_node_has_no_ejected_and_reads_as_not_ejected() {
        let mut json = serde_json::to_value(entry("sda1", Some("MUSIC"), suggested())).unwrap();
        assert_eq!(json["ejected"], false);
        json.as_object_mut().unwrap().remove("ejected");
        let read: DeviceEntry = serde_json::from_value(json).unwrap();
        assert!(!read.ejected);
    }

    fn suggested() -> DeviceState {
        DeviceState::Unregistered {
            marker: None,
            suggestion: Some(RoleSuggestion::Recordings {
                profile: RecorderProfile::Dr40x,
            }),
        }
    }

    fn reference(text: &str) -> DeviceRef {
        text.parse().unwrap()
    }

    #[test]
    fn a_recorder_card_is_summarised_with_its_suggestion() {
        assert_eq!(
            entry("sda1", Some("DR-40X"), suggested()).summary(),
            "DR-40X (unregistered, suggested: recordings)"
        );
    }

    #[test]
    fn a_medium_without_a_label_is_named_by_its_kernel_name() {
        let plain = DeviceState::Unregistered {
            marker: None,
            suggestion: None,
        };
        assert_eq!(entry("sdb1", None, plain).summary(), "sdb1 (unregistered)");
        let unreadable = DeviceState::Unreadable {
            cause: UnreadableCause::UnsupportedFilesystem {
                filesystem: Some(Filesystem::Other("ntfs".into())),
            },
        };
        assert_eq!(
            entry("sdc1", Some("BACKUP"), unreadable).summary(),
            "BACKUP (unreadable: filesystem ntfs is not supported (only vfat and exfat))"
        );
        let none = DeviceState::Unreadable {
            cause: UnreadableCause::NoMedium,
        };
        assert_eq!(
            entry("sdd", None, none).summary(),
            "sdd (unreadable: no medium)"
        );
    }

    #[test]
    fn a_device_is_found_by_kernel_name_or_label_without_regard_to_case() {
        let entries = [
            entry("sda1", Some("DR-40X"), suggested()),
            entry("sdb1", Some("MUSIC"), suggested()),
        ];
        for typed in ["sda1", "DR-40X", "dr-40x"] {
            assert_eq!(
                resolve(&entries, &reference(typed))
                    .unwrap()
                    .device
                    .as_str(),
                "sda1"
            );
        }
        assert_eq!(
            resolve(&entries, &reference("nothing")),
            Err(DevicesError::NotFound {
                device: reference("nothing")
            })
        );
    }

    #[test]
    fn a_label_two_media_share_names_neither() {
        // Two DR-40X cards at once: the label is ambiguous, the kernel name is not.
        let entries = [
            entry("sda1", Some("DR-40X"), suggested()),
            entry("sdb1", Some("DR-40X"), suggested()),
        ];
        let error = resolve(&entries, &reference("DR-40X")).unwrap_err();
        assert_eq!(
            error.to_string(),
            "DR-40X names more than one attached device (sda1, sdb1); use a kernel name"
        );
        assert_eq!(
            resolve(&entries, &reference("sdb1"))
                .unwrap()
                .device
                .as_str(),
            "sdb1"
        );
    }

    #[test]
    fn a_reference_is_a_kernel_name_if_it_can_be_one_and_a_label_otherwise() {
        assert!(matches!(reference("sda1"), DeviceRef::Kernel(_)));
        assert!(matches!(reference("DR-40X"), DeviceRef::Label(_)));
        assert!(matches!(reference("MY CARD"), DeviceRef::Label(_)));
        for bad in ["", "  ", " DR-40X", "a\nb", "\0"] {
            assert!(bad.parse::<DeviceRef>().is_err(), "{bad:?}");
        }
        assert!(serde_json::from_str::<DeviceRef>("\"\"").is_err());
        // On the wire it is the text, and reads back as the same kind.
        for text in ["sda1", "DR-40X"] {
            let json = serde_json::to_string(&reference(text)).unwrap();
            assert_eq!(json, format!("\"{text}\""));
            assert_eq!(
                serde_json::from_str::<DeviceRef>(&json).unwrap(),
                reference(text)
            );
        }
    }

    #[test]
    fn a_label_that_looks_like_a_kernel_name_is_still_found_by_its_label() {
        let entries = [entry("sda1", Some("USB"), suggested())];
        assert!(matches!(reference("usb"), DeviceRef::Kernel(_)));
        assert_eq!(
            resolve(&entries, &reference("usb"))
                .unwrap()
                .device
                .as_str(),
            "sda1"
        );
        assert_eq!(
            resolve(&entries, &reference("USB"))
                .unwrap()
                .device
                .as_str(),
            "sda1"
        );
    }

    #[test]
    fn a_kernel_name_and_a_label_that_spell_the_same_are_ambiguous() {
        // A card labelled "sdb1" in sda1, and the device sdb1: `sdb1` names both.
        let entries = [
            entry("sda1", Some("sdb1"), suggested()),
            entry("sdb1", Some("OTHER"), suggested()),
        ];
        let error = resolve(&entries, &reference("sdb1")).unwrap_err();
        assert!(matches!(error, DevicesError::Ambiguous { .. }), "{error}");
    }

    #[test]
    fn requests_and_answers_roundtrip_on_the_wire() {
        let request = DevicesRequest::GetDeviceStatus {
            device: reference("DR-40X"),
        };
        let json = serde_json::to_string(&request).unwrap();
        assert_eq!(json, r#"{"op":"GetDeviceStatus","device":"DR-40X"}"#);
        assert_eq!(
            serde_json::from_str::<DevicesRequest>(&json).unwrap(),
            request
        );
        assert_eq!(
            serde_json::to_string(&DevicesRequest::ListDevices).unwrap(),
            r#"{"op":"ListDevices"}"#
        );

        let list = DevicesResponse::Devices {
            devices: vec![
                entry("sda1", Some("DR-40X"), suggested()),
                entry(
                    "sdb1",
                    None,
                    DeviceState::Unreadable {
                        cause: UnreadableCause::Failed {
                            message: "mount failed".into(),
                        },
                    },
                ),
            ],
        };
        let json = serde_json::to_string(&list).unwrap();
        assert!(json.starts_with(r#"{"op":"Devices","devices":["#), "{json}");
        assert_eq!(
            serde_json::from_str::<DevicesResponse>(&json).unwrap(),
            list
        );

        let status = DevicesResponse::DeviceStatus {
            status: DeviceStatus {
                entry: entry("sda1", Some("DR-40X"), suggested()),
                detail: DeviceDetail::ListingFailed {
                    message: "boom".into(),
                },
            },
        };
        let json = serde_json::to_string(&status).unwrap();
        assert!(
            json.starts_with(r#"{"op":"DeviceStatus","status":{"#),
            "{json}"
        );
        assert_eq!(
            serde_json::from_str::<DevicesResponse>(&json).unwrap(),
            status
        );

        let error = DevicesResponse::Error {
            error: DevicesError::NotFound {
                device: reference("x"),
            },
        };
        let json = serde_json::to_string(&error).unwrap();
        assert_eq!(
            serde_json::from_str::<DevicesResponse>(&json).unwrap(),
            error
        );
    }

    const ID: &str = "67e55044-10b1-426f-9247-bb680e5fe0c8";

    pub(crate) fn registration(name: &str) -> Registration {
        Registration {
            id: ID.parse().unwrap(),
            name: name.parse().unwrap(),
            role: Role::recordings(dr40x()),
            registered_at: "2026-12-01T10:30:00Z".parse().unwrap(),
        }
    }

    #[test]
    fn a_registered_medium_is_shown_by_its_role_and_name() {
        let registered = DeviceState::Registered {
            registration: registration("DR-40X"),
        };
        assert_eq!(
            entry("sda1", Some("DR-40X"), registered).summary(),
            "Recordings: DR-40X (registered)"
        );
        // The registered name is what shows, not the label of the card.
        let renamed = DeviceState::Registered {
            registration: registration("Booth recorder"),
        };
        assert_eq!(
            entry("sda1", Some("DR-40X"), renamed).summary(),
            "Recordings: Booth recorder (registered)"
        );
    }

    #[test]
    fn a_conflict_says_which_id_is_carried_twice() {
        let conflict = DeviceState::Conflict {
            id: ID.parse().unwrap(),
        };
        assert_eq!(
            entry("sda1", Some("DR-40X"), conflict).summary(),
            format!("DR-40X (conflict: another attached medium carries the id {ID})")
        );
    }

    #[test]
    fn a_display_name_is_a_plain_word_or_phrase() {
        for good in ["DR-40X", "Booth recorder", "Åsa's card", "x"] {
            assert_eq!(good.parse::<DisplayName>().unwrap().as_str(), good);
        }
        let too_long = "x".repeat(65);
        for bad in ["", " DR", "DR ", "a\nb", "\t", too_long.as_str()] {
            assert!(bad.parse::<DisplayName>().is_err(), "{bad:?}");
        }
        assert!("x".repeat(64).parse::<DisplayName>().is_ok());
        assert!(serde_json::from_str::<DisplayName>("\"\"").is_err());
        assert_eq!(
            DisplayName::from(&KernelName::new("sda1").unwrap()).as_str(),
            "sda1"
        );
    }

    #[test]
    fn a_registration_is_flat_json_with_the_role_by_name() {
        let json = serde_json::to_value(registration("DR-40X")).unwrap();
        assert_eq!(
            json,
            serde_json::json!({
                "id": ID,
                "name": "DR-40X",
                "role": "recordings",
                "profile": "dr-40x",
                "registered_at": "2026-12-01T10:30:00Z"
            })
        );
        assert_eq!(
            serde_json::from_value::<Registration>(json).unwrap(),
            registration("DR-40X")
        );
        assert_eq!(Role::recordings(dr40x()).to_string(), "recordings");
    }

    #[test]
    fn a_role_written_before_profiles_is_a_dr40x_and_is_written_out_with_its_profile() {
        // The marker of a card registered before the profile existed.
        let old: Role = serde_json::from_str(r#"{"role":"recordings"}"#).unwrap();
        assert_eq!(old, Role::recordings(RecorderProfile::Dr40x));
        assert_eq!(
            serde_json::to_string(&old).unwrap(),
            r#"{"role":"recordings","profile":"dr-40x"}"#
        );
        // The same inside a registration, as the registry file has it.
        let registration: Registration = serde_json::from_value(serde_json::json!({
            "id": ID,
            "name": "DR-40X",
            "role": "recordings",
            "registered_at": "2026-12-01T10:30:00Z"
        }))
        .unwrap();
        assert_eq!(registration, self::registration("DR-40X"));
        assert!(serde_json::from_str::<Role>(r#"{"role":"recordings","profile":"dr-1"}"#).is_err());
    }

    #[test]
    fn registering_travels_as_a_request_with_an_optional_name() {
        let request = DevicesRequest::Register {
            device: reference("DR-40X"),
            role: Role::recordings(dr40x()),
            name: None,
        };
        let json = serde_json::to_string(&request).unwrap();
        assert_eq!(
            json,
            r#"{"op":"Register","device":"DR-40X","role":"recordings","profile":"dr-40x","name":null}"#
        );
        assert_eq!(
            serde_json::from_str::<DevicesRequest>(&json).unwrap(),
            request
        );
        // A client that leaves the name out altogether.
        assert_eq!(
            serde_json::from_str::<DevicesRequest>(
                r#"{"op":"Register","device":"DR-40X","role":"recordings"}"#
            )
            .unwrap(),
            request
        );
        let named = DevicesRequest::Register {
            device: reference("sda1"),
            role: Role::recordings(dr40x()),
            name: Some("Booth".parse().unwrap()),
        };
        let json = serde_json::to_string(&named).unwrap();
        assert_eq!(
            serde_json::from_str::<DevicesRequest>(&json).unwrap(),
            named
        );
        // A name that is not one never parses.
        assert!(serde_json::from_str::<DevicesRequest>(
            r#"{"op":"Register","device":"sda1","role":"recordings","name":" "}"#
        )
        .is_err());
    }

    #[test]
    fn the_registration_answers_and_states_roundtrip() {
        let answers = [
            DevicesResponse::Registered {
                registration: registration("DR-40X"),
            },
            DevicesResponse::Devices {
                devices: vec![
                    entry(
                        "sda1",
                        Some("DR-40X"),
                        DeviceState::Registered {
                            registration: registration("DR-40X"),
                        },
                    ),
                    entry(
                        "sdb1",
                        None,
                        DeviceState::Conflict {
                            id: ID.parse().unwrap(),
                        },
                    ),
                ],
            },
        ];
        for answer in answers {
            let json = serde_json::to_string(&answer).unwrap();
            assert_eq!(
                serde_json::from_str::<DevicesResponse>(&json).unwrap(),
                answer
            );
        }
    }

    #[test]
    fn every_registration_refusal_says_what_to_do_and_roundtrips() {
        let device = KernelName::new("sda1").unwrap();
        let id: DeviceId = ID.parse().unwrap();
        let errors = [
            (
                DevicesError::Unreadable {
                    device: device.clone(),
                    cause: UnreadableCause::NoMedium,
                },
                "sda1 cannot be registered: no medium",
            ),
            (
                DevicesError::Conflict {
                    device: device.clone(),
                    id,
                },
                "sda1 carries the id 67e55044-10b1-426f-9247-bb680e5fe0c8, which another attached medium carries too; take one of them out",
            ),
            (
                DevicesError::AlreadyRegistered {
                    device: device.clone(),
                    id,
                    name: "DR-40X".parse().unwrap(),
                    role: Role::recordings(dr40x()),
                },
                "sda1 is already registered as recordings (DR-40X, id 67e55044-10b1-426f-9247-bb680e5fe0c8), not as the role asked for",
            ),
            (
                DevicesError::MarkerNotWritten {
                    device,
                    message: "read-only file system".into(),
                },
                "cannot write the marker to sda1: read-only file system",
            ),
            (
                DevicesError::RegistryNotSaved {
                    message: "disk full".into(),
                },
                "cannot save the registry: disk full",
            ),
        ];
        for (error, text) in errors {
            assert_eq!(error.to_string(), text);
            let json = serde_json::to_string(&error).unwrap();
            assert_eq!(serde_json::from_str::<DevicesError>(&json).unwrap(), error);
        }
    }

    #[test]
    fn an_eject_answer_says_what_became_of_the_power_off_and_older_nodes_say_nothing() {
        let ejected = |power| DevicesResponse::Ejected {
            device: KernelName::new("sda1").unwrap(),
            name: "MUSIC".into(),
            power,
        };
        assert_eq!(
            serde_json::to_string(&ejected(PowerOutcome::Done)).unwrap(),
            r#"{"op":"Ejected","device":"sda1","name":"MUSIC","power":{"result":"done"}}"#
        );
        assert_eq!(
            serde_json::to_string(&ejected(PowerOutcome::Skipped {
                reason: "a card reader".into()
            }))
            .unwrap(),
            r#"{"op":"Ejected","device":"sda1","name":"MUSIC","power":{"result":"skipped","reason":"a card reader"}}"#
        );
        // The answer of a node from before power-off: it did not work, as far as is known.
        let old = r#"{"op":"Ejected","device":"sda1","name":"MUSIC"}"#;
        assert_eq!(
            serde_json::from_str::<DevicesResponse>(old).unwrap(),
            ejected(PowerOutcome::Failed)
        );
    }

    #[test]
    fn eject_travels_and_its_answers_and_refusals_roundtrip() {
        let request = DevicesRequest::Eject {
            device: reference("MUSIC"),
        };
        let json = serde_json::to_string(&request).unwrap();
        assert_eq!(json, r#"{"op":"Eject","device":"MUSIC"}"#);
        assert_eq!(
            serde_json::from_str::<DevicesRequest>(&json).unwrap(),
            request
        );
        let answers = [
            DevicesResponse::Ejected {
                device: KernelName::new("sda1").unwrap(),
                name: "MUSIC".into(),
                power: PowerOutcome::Failed,
            },
            DevicesResponse::Ejected {
                device: KernelName::new("sda1").unwrap(),
                name: "MUSIC".into(),
                power: PowerOutcome::Done,
            },
            DevicesResponse::Ejected {
                device: KernelName::new("sda1").unwrap(),
                name: "MUSIC".into(),
                power: PowerOutcome::Skipped {
                    reason: "other partitions are attached".into(),
                },
            },
            DevicesResponse::Error {
                error: DevicesError::Busy {
                    device: KernelName::new("sda1").unwrap(),
                    what: "an import of a drive".into(),
                },
            },
            DevicesResponse::Error {
                error: DevicesError::EjectFailed {
                    device: KernelName::new("sda1").unwrap(),
                    message: "target is busy".into(),
                },
            },
        ];
        for answer in answers {
            let json = serde_json::to_string(&answer).unwrap();
            assert_eq!(
                serde_json::from_str::<DevicesResponse>(&json).unwrap(),
                answer
            );
        }
        assert_eq!(
            DevicesError::Busy {
                device: KernelName::new("sda1").unwrap(),
                what: "an import of a drive".into()
            }
            .to_string(),
            "cannot eject sda1 now: an import of a drive is still running; try again in a moment"
        );
    }

    #[test]
    fn a_device_id_reads_and_writes_a_uuid() {
        let id: DeviceId = "67e55044-10b1-426f-9247-bb680e5fe0c8".parse().unwrap();
        assert_eq!(id.to_string(), "67e55044-10b1-426f-9247-bb680e5fe0c8");
        assert_eq!(
            serde_json::to_string(&id).unwrap(),
            "\"67e55044-10b1-426f-9247-bb680e5fe0c8\""
        );
        assert!("not-a-uuid".parse::<DeviceId>().is_err());
    }
}
