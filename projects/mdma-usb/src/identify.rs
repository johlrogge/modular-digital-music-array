//! Identifying an inserted medium (ADR-039 §2.3).
//!
//! One path for every medium: mount it read-only, read the marker, look at its layout, unmount.
//! Reading is not acting: the mount is read-only and `noexec`, and nothing is copied. A medium
//! whose filesystem is not vfat or exfat is never mounted at all. Slice U1 has no registry, so
//! every medium comes out `Unregistered` (or `Unreadable`); the pure `identify(registry,
//! attached)` arrives with the registry in U2 (see `device_registry`).

use crate::hardware::{Hardware, Mounts};
use device_registry::read_marker;
use recorder_import::RecorderProfile;
use removable_media::{Filesystem, RemovableDevice};
use usb_protocol::{DeviceEntry, DeviceFingerprint, DeviceState, RoleSuggestion, UnreadableCause};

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

/// What `device` is, found by mounting it read-only and looking.
pub fn identify<H: Hardware>(mounts: &Mounts<H>, device: &RemovableDevice) -> DeviceEntry {
    let state = match cannot_be_read(device) {
        Some(cause) => DeviceState::Unreadable { cause },
        None => {
            let label = device.label.as_ref().map(|label| label.as_str());
            match mounts.with_mounted(&device.device, |root| {
                (read_marker(root), RecorderProfile::suggest(label, root))
            }) {
                Ok((marker, profile)) => DeviceState::Unregistered {
                    marker,
                    suggestion: profile.map(|profile| RoleSuggestion::Recordings { profile }),
                },
                Err(e) => DeviceState::Unreadable {
                    cause: UnreadableCause::Failed {
                        message: e.to_string(),
                    },
                },
            }
        }
    };
    DeviceEntry {
        device: device.device.clone(),
        fingerprint: DeviceFingerprint::from(device),
        state,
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

    fn plugged(label: Option<&str>, fs: Filesystem, root: &Path) -> Mounts<FakeHardware> {
        let hardware = FakeHardware::default();
        hardware.plug("sda", "sda1", label, fs, root);
        Mounts::new(hardware)
    }

    fn identified(mounts: &Mounts<FakeHardware>) -> DeviceEntry {
        let device = mounts.hardware().list_removable().unwrap().remove(0);
        mounts.hardware().clear_log();
        identify(mounts, &device)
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
            panic!("a medium is unregistered in this slice");
        };
        assert_eq!(marker, Some(ID.parse().unwrap()));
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
            identify(&mounts, &device).state,
            DeviceState::Unreadable {
                cause: UnreadableCause::NoMedium
            }
        );
        device.medium_present = true;
        device.fs = None;
        assert_eq!(
            identify(&mounts, &device).state,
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
