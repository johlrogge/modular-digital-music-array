//! Looking at an inserted medium (ADR-039 §2.3).
//!
//! One path for every medium: mount it read-only, read the marker, look at its layout, unmount.
//! Reading is not acting: the mount is read-only and `noexec`, and nothing is copied. A medium
//! whose filesystem is not vfat or exfat is never mounted at all.
//!
//! What was seen is a [`Seen`]. What the medium *is* (registered, unregistered, a conflict) is
//! decided later and purely, by `device_registry::identify`, from what was seen and the registry
//! as it is then: so a registration shows at once, and no medium is mounted again for it.

use crate::hardware::{Hardware, MountError, Mounts};
use device_registry::{read_marker, Reading};
use recorder_import::RecorderProfile;
use rekordbox_import::stick::EXPORT_PDB;
use removable_media::{DiskSeq, Filesystem, KernelName, RemovableDevice};
use std::path::Path;
use std::sync::Arc;
use usb_protocol::{
    DeviceEntry, DeviceFingerprint, DeviceState, MediumContent, RoleSuggestion, UnreadableCause,
};

/// What the layout under `root` says the medium holds. Read-only: a symlink is not followed (it
/// could point anywhere), so only a regular file counts.
fn content_of(root: &Path) -> Option<MediumContent> {
    std::fs::symlink_metadata(root.join(EXPORT_PDB))
        .ok()
        .filter(|meta| meta.file_type().is_file())
        .map(|_| MediumContent::RekordboxStick)
}

/// One attached medium, as it was looked at.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Seen {
    pub device: KernelName,
    pub fingerprint: DeviceFingerprint,
    /// Which medium was in the device: a write is only ever made to this one.
    pub diskseq: Option<DiskSeq>,
    pub reading: Reading,
    /// What its layout says it holds, if recognised: see [`MediumContent`].
    pub content: Option<MediumContent>,
    /// The medium could not be looked at because the device is held (by an import) for another
    /// one, so `reading` only says so. Identify it again when the hold is gone: the poller does,
    /// at its next poll, with no change event to wait for.
    pub pending: bool,
}

impl Seen {
    /// This medium as listed, in `state`.
    pub fn entry(&self, state: DeviceState) -> DeviceEntry {
        DeviceEntry {
            device: self.device.clone(),
            fingerprint: self.fingerprint.clone(),
            state,
            content: self.content,
            // whether it was ejected is the mounts' to say, when the service lists it
            ejected: false,
        }
    }
}

/// Why `device` is not mounted to be looked at, if it is not.
fn cannot_be_read(device: &RemovableDevice) -> Option<UnreadableCause> {
    if !device.medium_present {
        return Some(UnreadableCause::NoMedium);
    }
    match device.fs.as_ref().and_then(Filesystem::mountable_type) {
        Some(_) => None,
        None => Some(UnreadableCause::UnsupportedFilesystem {
            filesystem: device.fs.clone(),
        }),
    }
}

/// What `device` looks like, found by mounting it read-only and looking.
pub fn observe<H: Hardware>(mounts: &Arc<Mounts<H>>, device: &RemovableDevice) -> Seen {
    let (reading, content, pending) = match cannot_be_read(device) {
        Some(cause) => (Reading::Unreadable(cause), None, false),
        None => {
            let label = device.label.as_ref().map(|label| label.as_str());
            match mounts.with_mounted(&device.device, device.diskseq, |root| {
                (
                    read_marker(root),
                    RecorderProfile::suggest(label, root),
                    content_of(root),
                )
            }) {
                Ok((marker, profile, content)) => (
                    Reading::Read {
                        marker,
                        suggestion: profile.map(|profile| RoleSuggestion::Recordings { profile }),
                    },
                    content,
                    false,
                ),
                // Another medium is being read in this device: not a verdict on this one.
                Err(e @ MountError::BusyWithAnotherMedium { .. }) => (
                    Reading::Unreadable(UnreadableCause::Failed {
                        message: format!("{e}; it is identified when that is done"),
                    }),
                    None,
                    true,
                ),
                Err(e) => (
                    Reading::Unreadable(UnreadableCause::Failed {
                        message: e.to_string(),
                    }),
                    None,
                    false,
                ),
            }
        }
    };
    Seen {
        device: device.device.clone(),
        fingerprint: DeviceFingerprint::from(device),
        diskseq: device.diskseq,
        reading,
        content,
        pending,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hardware::fake::FakeHardware;
    use device_registry::MARKER_PATH;
    use pretty_assertions::assert_eq;
    use removable_media::{DiskSeq, Filesystem, KernelName};
    use std::fs;
    use std::path::Path;

    const ID: &str = "67e55044-10b1-426f-9247-bb680e5fe0c8";

    fn card(music_dir: bool, marker: Option<&str>) -> tempfile::TempDir {
        let card = tempfile::tempdir().unwrap();
        if music_dir {
            fs::create_dir(card.path().join("MUSIC")).unwrap();
        }
        if let Some(marker) = marker {
            fs::create_dir(card.path().join(".mdma")).unwrap();
            fs::write(card.path().join(MARKER_PATH), marker).unwrap();
        }
        card
    }

    fn plugged(label: Option<&str>, fs: Filesystem, root: &Path) -> Arc<Mounts<FakeHardware>> {
        let hardware = FakeHardware::default();
        hardware.plug("sda", "sda1", label, fs, root);
        Arc::new(Mounts::new(hardware))
    }

    /// What the medium is, with nothing registered.
    fn state_of(seen: &Seen) -> DeviceState {
        device_registry::identify(
            &device_registry::Registry::default(),
            std::slice::from_ref(&seen.reading),
        )
        .remove(0)
    }

    fn identified(mounts: &Arc<Mounts<FakeHardware>>) -> DeviceEntry {
        let device = mounts.hardware().list_removable().unwrap().remove(0);
        mounts.hardware().clear_log();
        let seen = observe(mounts, &device);
        seen.entry(state_of(&seen))
    }

    #[test]
    fn a_recorder_card_is_unregistered_with_a_recordings_suggestion() {
        let card = card(true, None);
        let mounts = plugged(Some("DR-40X"), Filesystem::Exfat, card.path());
        let entry = identified(&mounts);
        assert_eq!(entry.device, KernelName::new("sda1").unwrap());
        assert_eq!(
            entry.state,
            DeviceState::Unregistered {
                marker: None,
                suggestion: Some(RoleSuggestion::Recordings {
                    profile: RecorderProfile::Dr40x
                })
            }
        );
        assert_eq!(
            entry.summary(),
            "DR-40X (unregistered, suggested: recordings)"
        );
        assert_eq!(entry.fingerprint.fs_uuid.unwrap().as_str(), "0123-4567");
    }

    #[test]
    fn it_is_mounted_read_only_for_the_looking_and_unmounted_after() {
        let card = card(true, None);
        let mounts = plugged(Some("DR-40X"), Filesystem::Exfat, card.path());
        identified(&mounts);
        assert_eq!(mounts.hardware().log(), ["mount sda1", "unmount sda1"]);
    }

    #[test]
    fn a_marker_on_the_medium_is_reported_not_trusted_to_register_it() {
        let card = card(
            true,
            Some(&format!(r#"{{"version":1,"device_id":"{ID}"}}"#)),
        );
        let mounts = plugged(Some("DR-40X"), Filesystem::Exfat, card.path());
        let DeviceState::Unregistered { marker, .. } = identified(&mounts).state else {
            panic!("a medium nobody registered is unregistered");
        };
        assert_eq!(marker, Some(ID.parse().unwrap()));
    }

    #[test]
    fn the_registry_decides_what_a_marked_medium_is_not_the_looking() {
        let card = card(
            true,
            Some(&format!(r#"{{"version":1,"device_id":"{ID}"}}"#)),
        );
        let mounts = plugged(Some("DR-40X"), Filesystem::Exfat, card.path());
        let device = mounts.hardware().list_removable().unwrap().remove(0);
        let seen = observe(&mounts, &device);
        let registry = device_registry::Registry::default().with(usb_protocol::Registration {
            id: ID.parse().unwrap(),
            name: "DR-40X".parse().unwrap(),
            role: usb_protocol::Role::recordings(usb_protocol::dr40x()),
            registered_at: "2026-12-01T10:30:00Z".parse().unwrap(),
        });
        // The same sighting, registered once the registry says so: nothing is mounted again.
        mounts.hardware().clear_log();
        let state = device_registry::identify(&registry, std::slice::from_ref(&seen.reading));
        assert!(matches!(state[0], DeviceState::Registered { .. }));
        assert_eq!(mounts.hardware().log(), Vec::<String>::new());
    }

    #[test]
    fn the_label_alone_or_the_layout_alone_suggests_nothing() {
        let no_music = card(false, None);
        let mounts = plugged(Some("DR-40X"), Filesystem::Exfat, no_music.path());
        assert_eq!(
            identified(&mounts).state,
            DeviceState::Unregistered {
                marker: None,
                suggestion: None
            }
        );
        let music_but_other_label = card(true, None);
        let mounts = plugged(
            Some("HOLIDAY"),
            Filesystem::Vfat,
            music_but_other_label.path(),
        );
        assert_eq!(
            identified(&mounts).state,
            DeviceState::Unregistered {
                marker: None,
                suggestion: None
            }
        );
    }

    fn with_pdb(card: &Path) {
        fs::create_dir_all(card.join("PIONEER/rekordbox")).unwrap();
        fs::write(card.join(EXPORT_PDB), b"pdb").unwrap();
    }

    #[test]
    fn a_stick_with_the_rekordbox_database_is_recognised_read_only() {
        let card = card(false, None);
        with_pdb(card.path());
        let mounts = plugged(Some("CDJ"), Filesystem::Vfat, card.path());
        let entry = identified(&mounts);
        assert_eq!(entry.content, Some(MediumContent::RekordboxStick));
        assert_eq!(mounts.hardware().log(), ["mount sda1", "unmount sda1"]);
    }

    #[test]
    fn a_medium_without_the_database_holds_nothing_special() {
        let card = card(true, None);
        fs::create_dir_all(card.path().join("PIONEER/rekordbox")).unwrap();
        let mounts = plugged(Some("DR-40X"), Filesystem::Exfat, card.path());
        assert_eq!(identified(&mounts).content, None);
    }

    #[cfg(unix)]
    #[test]
    fn a_database_that_is_a_symlink_does_not_count() {
        let card = card(false, None);
        fs::create_dir_all(card.path().join("PIONEER/rekordbox")).unwrap();
        let target = card.path().join("elsewhere");
        fs::write(&target, b"pdb").unwrap();
        std::os::unix::fs::symlink(&target, card.path().join(EXPORT_PDB)).unwrap();
        let mounts = plugged(Some("CDJ"), Filesystem::Vfat, card.path());
        assert_eq!(identified(&mounts).content, None);
    }

    #[test]
    fn a_filesystem_that_is_not_fat_or_exfat_is_never_mounted() {
        let card = card(true, None);
        let mounts = plugged(
            Some("BACKUP"),
            Filesystem::Other("ntfs".into()),
            card.path(),
        );
        let entry = identified(&mounts);
        assert_eq!(
            entry.state,
            DeviceState::Unreadable {
                cause: UnreadableCause::UnsupportedFilesystem {
                    filesystem: Some(Filesystem::Other("ntfs".into()))
                }
            }
        );
        assert_eq!(mounts.hardware().log(), Vec::<String>::new());
    }

    #[test]
    fn an_empty_reader_or_unknown_filesystem_is_never_mounted() {
        let card = card(true, None);
        let mounts = plugged(Some("DR-40X"), Filesystem::Exfat, card.path());
        let mut device = mounts.hardware().list_removable().unwrap().remove(0);
        mounts.hardware().clear_log();
        device.medium_present = false;
        assert_eq!(
            state_of(&observe(&mounts, &device)),
            DeviceState::Unreadable {
                cause: UnreadableCause::NoMedium
            }
        );
        device.medium_present = true;
        device.fs = None;
        assert_eq!(
            state_of(&observe(&mounts, &device)),
            DeviceState::Unreadable {
                cause: UnreadableCause::UnsupportedFilesystem { filesystem: None }
            }
        );
        assert_eq!(mounts.hardware().log(), Vec::<String>::new());
    }

    #[test]
    fn a_device_held_for_another_medium_is_to_be_identified_later_not_given_up_on() {
        let card = card(true, None);
        let mounts = plugged(Some("DR-40X"), Filesystem::Exfat, card.path());
        let _lease = mounts
            .lease(&KernelName::new("sda1").unwrap(), Some(DiskSeq::new(1)))
            .unwrap();
        let mut device = mounts.hardware().list_removable().unwrap().remove(0);
        device.diskseq = Some(DiskSeq::new(2));
        mounts.hardware().clear_log();
        let seen = observe(&mounts, &device);
        assert!(seen.pending);
        assert_eq!(seen.diskseq, Some(DiskSeq::new(2)));
        assert!(matches!(
            state_of(&seen),
            DeviceState::Unreadable {
                cause: UnreadableCause::Failed { .. }
            }
        ));
        // Nothing was asked of the admin service for it.
        assert_eq!(mounts.hardware().log(), Vec::<String>::new());

        // A medium that was read, or that cannot be, is not pending.
        let plain = plugged(Some("DR-40X"), Filesystem::Exfat, card.path());
        let device = plain.hardware().list_removable().unwrap().remove(0);
        assert!(!observe(&plain, &device).pending);
        plain.hardware().state.lock().unwrap().fail_mount = true;
        assert!(!observe(&plain, &device).pending);
    }

    #[test]
    fn a_mount_that_fails_is_unreadable_with_the_reason_and_nothing_to_unmount() {
        let card = card(true, None);
        let mounts = plugged(Some("DR-40X"), Filesystem::Exfat, card.path());
        mounts.hardware().state.lock().unwrap().fail_mount = true;
        let entry = identified(&mounts);
        assert_eq!(
            entry.state,
            DeviceState::Unreadable {
                cause: UnreadableCause::Failed {
                    message: "failed to mount sda1: no driver".into()
                }
            }
        );
        assert_eq!(mounts.hardware().log(), ["mount sda1"]);
    }
}
