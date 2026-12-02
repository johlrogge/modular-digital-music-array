//! Looking at an inserted medium (ADR-039 §2.3).
//!
//! One path for every medium: mount it read-only, read the marker, look at its layout, unmount.
//! Reading is not acting: the mount is read-only and `noexec`, and nothing is copied. A medium
//! whose filesystem is not vfat or exfat is never mounted at all.
//!
//! What was seen is a [`Seen`]. What the medium *is* (registered, unregistered, a conflict) is
//! decided later and purely, by `device_registry::identify`, from what was seen and the registry
//! as it is then: so a registration shows at once, and no medium is mounted again for it.

use crate::hardware::{Hardware, Mounts};
use device_registry::{read_marker, Reading};
use recorder_import::RecorderProfile;
use removable_media::{DiskSeq, Filesystem, KernelName, RemovableDevice};
use std::sync::Arc;
use usb_protocol::{DeviceEntry, DeviceFingerprint, DeviceState, RoleSuggestion, UnreadableCause};

/// One attached medium, as it was looked at.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Seen {
    pub device: KernelName,
    pub fingerprint: DeviceFingerprint,
    /// Which medium was in the device: a write is only ever made to this one.
    pub diskseq: Option<DiskSeq>,
    pub reading: Reading,
}

impl Seen {
    /// This medium as listed, in `state`.
    pub fn entry(&self, state: DeviceState) -> DeviceEntry {
        DeviceEntry {
            device: self.device.clone(),
            fingerprint: self.fingerprint.clone(),
            state,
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
    let reading = match cannot_be_read(device) {
        Some(cause) => Reading::Unreadable(cause),
        None => {
            let label = device.label.as_ref().map(|label| label.as_str());
            match mounts.with_mounted(&device.device, device.diskseq, |root| {
                (read_marker(root), RecorderProfile::suggest(label, root))
            }) {
                Ok((marker, profile)) => Reading::Read {
                    marker,
                    suggestion: profile.map(|profile| RoleSuggestion::Recordings { profile }),
                },
                Err(e) => Reading::Unreadable(UnreadableCause::Failed {
                    message: e.to_string(),
                }),
            }
        }
    };
    Seen {
        device: device.device.clone(),
        fingerprint: DeviceFingerprint::from(device),
        diskseq: device.diskseq,
        reading,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hardware::fake::FakeHardware;
    use device_registry::MARKER_PATH;
    use pretty_assertions::assert_eq;
    use removable_media::{Filesystem, KernelName};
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
