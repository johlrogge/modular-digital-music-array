//! Which partition of a drive holds the music (ADR-048 "Which partition").
//!
//! A Mac GPT drive carries an EFI partition (vfat) beside the data, a Windows drive a recovery
//! partition. A person names a drive (`sda`) or a partition (`sda1`); a drive with several
//! partitions is not guessed at silently: the largest data partition is chosen and the status says
//! so, with how to name another.

use removable_media::{ByteSize, Filesystem, KernelName};
use usb_protocol::{resolve, DeviceEntry, DeviceRef, DevicesError, ImportRefusal};

/// The labels of the partitions a computer keeps for itself.
const SYSTEM_LABELS: [&str; 6] = [
    "EFI",
    "ESP",
    "EFI SYSTEM PARTITION",
    "RECOVERY",
    "WINRE",
    "SYSTEM RESERVED",
];

/// A small FAT partition that sits beside a bigger one is the computer's, not the music's.
const SMALL_SYSTEM: u64 = 1 << 30;

/// The partition to import, and what to tell the person about the choice.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chosen {
    pub entry: DeviceEntry,
    pub note: Option<String>,
}

/// A partition of the computer's own: named for it, or a small FAT one beside a bigger partition.
fn looks_like_system(entry: &DeviceEntry, siblings: &[&DeviceEntry]) -> bool {
    let labelled = entry.fingerprint.label.as_ref().is_some_and(|label| {
        let label = label.as_str().trim();
        SYSTEM_LABELS.iter().any(|s| label.eq_ignore_ascii_case(s))
    });
    let small_beside_bigger = entry.fingerprint.size < ByteSize::new(SMALL_SYSTEM)
        && siblings
            .iter()
            .any(|other| other.fingerprint.size > entry.fingerprint.size);
    labelled || (small_beside_bigger && entry.fingerprint.fs == Some(Filesystem::Vfat))
}

fn describe(entry: &DeviceEntry) -> String {
    let label = entry
        .fingerprint
        .label
        .as_ref()
        .map_or(String::new(), |label| format!(", {label}"));
    format!("{} ({}{label})", entry.device, entry.fingerprint.size)
}

/// The partition of `candidates` that holds the music: not the computer's, then the largest. Says
/// so when it had a choice.
fn best(candidates: &[&DeviceEntry], disk: &KernelName) -> Result<Chosen, ImportRefusal> {
    let usable: Vec<&DeviceEntry> = candidates
        .iter()
        .copied()
        .filter(|entry| entry.fingerprint.fs.is_some())
        .collect();
    if usable.is_empty() {
        return Err(ImportRefusal::Unusable {
            message: format!("{disk} holds no partition with a file system the node can read"),
        });
    }
    let data: Vec<&DeviceEntry> = usable
        .iter()
        .copied()
        .filter(|entry| !looks_like_system(entry, &usable))
        .collect();
    // Only system-looking partitions: take the largest of them rather than refuse.
    let pool = if data.is_empty() { &usable } else { &data };
    let chosen = pool
        .iter()
        .copied()
        .max_by_key(|entry| {
            (
                entry.fingerprint.size,
                std::cmp::Reverse(entry.device.clone()),
            )
        })
        .expect("the pool is not empty");
    let note = (usable.len() > 1).then(|| {
        let others: Vec<&DeviceEntry> = usable
            .iter()
            .copied()
            .filter(|entry| entry.device != chosen.device)
            .collect();
        format!(
            "{disk} has {} partitions: importing {}, the largest data partition (not {}); \
             name a partition (for example {}) to import another",
            usable.len(),
            describe(chosen),
            others
                .iter()
                .map(|entry| describe(entry))
                .collect::<Vec<_>>()
                .join(", "),
            others[0].device,
        )
    });
    Ok(Chosen {
        entry: chosen.clone(),
        note,
    })
}

/// What a person named: one medium, or a drive with all its partitions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Named {
    /// The partition, or the drive (`sda`).
    pub device: KernelName,
    /// What the person knows it by: the label (the labels of a drive's partitions), else the name.
    pub name: String,
    pub partitions: Vec<DeviceEntry>,
}

/// The media `device` names, for what is done to the whole of it (an eject): a partition, or every
/// partition of a drive named by its kernel name (`sda`).
pub fn named(
    entries: &[DeviceEntry],
    disk_of: impl Fn(&KernelName) -> Option<KernelName>,
    device: &DeviceRef,
) -> Result<Named, DevicesError> {
    match resolve(entries, device) {
        Ok(entry) => Ok(Named {
            device: entry.device.clone(),
            name: entry.name(),
            partitions: vec![entry.clone()],
        }),
        Err(DevicesError::NotFound { device: missing }) => {
            if let DeviceRef::Kernel(disk) = &missing {
                let partitions: Vec<DeviceEntry> = entries
                    .iter()
                    .filter(|entry| disk_of(&entry.device).as_ref() == Some(disk))
                    .cloned()
                    .collect();
                if !partitions.is_empty() {
                    let name = partitions
                        .iter()
                        .map(DeviceEntry::name)
                        .collect::<Vec<_>>()
                        .join(", ");
                    return Ok(Named {
                        device: disk.clone(),
                        name,
                        partitions,
                    });
                }
            }
            Err(DevicesError::NotFound { device: missing })
        }
        Err(error) => Err(error),
    }
}

/// The partition of the attached media that `device` names: a partition itself, or a drive with
/// partitions (then the one that holds the music). `disk_of` says which drive a partition is on.
pub fn choose(
    entries: &[DeviceEntry],
    disk_of: impl Fn(&KernelName) -> Option<KernelName>,
    device: &DeviceRef,
) -> Result<Chosen, ImportRefusal> {
    let on_disk = |disk: &KernelName| -> Vec<&DeviceEntry> {
        entries
            .iter()
            .filter(|entry| disk_of(&entry.device).as_ref() == Some(disk))
            .collect()
    };
    match resolve(entries, device) {
        Ok(entry) => {
            // A partition that is named is the one that is meant, unless it is the computer's
            // own and the drive has music beside it.
            let Some(disk) = disk_of(&entry.device) else {
                return Ok(Chosen {
                    entry: entry.clone(),
                    note: None,
                });
            };
            let siblings = on_disk(&disk);
            if looks_like_system(entry, &siblings) && siblings.len() > 1 {
                let others: Vec<&DeviceEntry> = siblings
                    .iter()
                    .copied()
                    .filter(|e| e.device != entry.device)
                    .collect();
                if let Ok(mut chosen) = best(&others, &disk) {
                    chosen.note = Some(format!(
                        "{} is the computer's own partition, not music: importing {} instead",
                        describe(entry),
                        describe(&chosen.entry)
                    ));
                    return Ok(chosen);
                }
            }
            Ok(Chosen {
                entry: entry.clone(),
                note: None,
            })
        }
        Err(DevicesError::NotFound { device: missing }) => {
            // `sda`: the drive, whose partitions are the media
            if let DeviceRef::Kernel(disk) = &missing {
                let parts = on_disk(disk);
                if !parts.is_empty() {
                    return best(&parts, disk);
                }
            }
            Err(ImportRefusal::Device {
                cause: DevicesError::NotFound { device: missing },
            })
        }
        Err(cause) => Err(ImportRefusal::Device { cause }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;
    use removable_media::{Filesystem, FsUuid, VolumeLabel};
    use usb_protocol::{DeviceFingerprint, DeviceState};

    fn part(name: &str, label: Option<&str>, fs: Option<Filesystem>, bytes: u64) -> DeviceEntry {
        DeviceEntry {
            device: KernelName::new(name).unwrap(),
            fingerprint: DeviceFingerprint {
                usb_id: "058f:6335".parse().unwrap(),
                usb_serial: None,
                fs,
                fs_uuid: Some(FsUuid::new("0123-4567")),
                label: label.map(VolumeLabel::new),
                size: ByteSize::new(bytes),
            },
            state: DeviceState::Unregistered {
                marker: None,
                suggestion: None,
            },
            content: None,
            ejected: false,
        }
    }

    const GB: u64 = 1_000_000_000;

    fn disk_of(name: &KernelName) -> Option<KernelName> {
        let text = name.as_str();
        let disk = text.trim_end_matches(|c: char| c.is_ascii_digit());
        KernelName::new(disk).ok()
    }

    fn reference(text: &str) -> DeviceRef {
        text.parse().unwrap()
    }

    /// A Mac GPT drive: an EFI partition, then the data.
    fn mac_drive() -> Vec<DeviceEntry> {
        vec![
            part("sda1", Some("EFI"), Some(Filesystem::Vfat), 200_000_000),
            part(
                "sda2",
                Some("Music"),
                Some(Filesystem::Other("hfsplus".into())),
                500 * GB,
            ),
        ]
    }

    fn chosen(entries: &[DeviceEntry], typed: &str) -> Result<Chosen, ImportRefusal> {
        choose(entries, disk_of, &reference(typed))
    }

    #[test]
    fn a_partition_that_is_named_is_the_one_imported_without_a_word() {
        let got = chosen(&mac_drive(), "sda2").unwrap();
        assert_eq!(got.entry.device.as_str(), "sda2");
        assert_eq!(got.note, None);
    }

    #[test]
    fn a_drive_with_an_efi_partition_imports_the_data_partition_and_says_so() {
        let got = chosen(&mac_drive(), "sda").unwrap();
        assert_eq!(got.entry.device.as_str(), "sda2");
        let note = got.note.unwrap();
        assert!(note.contains("importing sda2"), "{note}");
        assert!(note.contains("not sda1"), "{note}");
        assert!(note.contains("name a partition"), "{note}");
    }

    #[test]
    fn naming_the_efi_partition_imports_the_music_beside_it_and_says_so() {
        let got = chosen(&mac_drive(), "sda1").unwrap();
        assert_eq!(got.entry.device.as_str(), "sda2");
        assert!(got.note.unwrap().contains("computer's own partition"));
    }

    #[test]
    fn the_label_of_a_system_partition_is_enough_whatever_its_size() {
        let entries = vec![
            part(
                "sdb1",
                Some("Recovery"),
                Some(Filesystem::Other("ntfs".into())),
                900 * GB,
            ),
            part(
                "sdb2",
                Some("Music"),
                Some(Filesystem::Other("ntfs".into())),
                100 * GB,
            ),
        ];
        let got = chosen(&entries, "sdb").unwrap();
        assert_eq!(got.entry.device.as_str(), "sdb2", "not the larger recovery");
    }

    #[test]
    fn of_several_data_partitions_the_largest_is_chosen_and_the_others_named() {
        let entries = vec![
            part("sdc1", Some("Old"), Some(Filesystem::Exfat), 100 * GB),
            part("sdc2", Some("Big"), Some(Filesystem::Exfat), 400 * GB),
        ];
        let got = chosen(&entries, "sdc").unwrap();
        assert_eq!(got.entry.device.as_str(), "sdc2");
        let note = got.note.unwrap();
        assert!(note.contains("2 partitions"), "{note}");
        assert!(note.contains("for example sdc1"), "{note}");
    }

    #[test]
    fn a_partition_without_a_file_system_is_not_a_candidate() {
        let entries = vec![
            part("sdd1", None, None, 400 * GB),
            part("sdd2", Some("Music"), Some(Filesystem::Exfat), 100 * GB),
        ];
        let got = chosen(&entries, "sdd").unwrap();
        assert_eq!(got.entry.device.as_str(), "sdd2");
        assert_eq!(got.note, None, "only one candidate: nothing to say");

        let none = vec![part("sde1", None, None, GB)];
        assert!(matches!(
            chosen(&none, "sde"),
            Err(ImportRefusal::Unusable { .. })
        ));
    }

    #[test]
    fn a_lone_partition_is_imported_even_when_it_looks_like_a_system_one() {
        let entries = vec![part("sdf1", Some("EFI"), Some(Filesystem::Vfat), GB / 10)];
        let got = chosen(&entries, "sdf1").unwrap();
        assert_eq!(got.entry.device.as_str(), "sdf1");
        assert_eq!(got.note, None);
    }

    #[test]
    fn a_drive_named_for_an_eject_is_all_its_partitions_and_a_partition_is_itself() {
        let entries = mac_drive();
        let whole = named(&entries, disk_of, &reference("sda")).unwrap();
        assert_eq!(whole.device.as_str(), "sda");
        assert_eq!(whole.partitions.len(), 2);
        assert_eq!(whole.name, "EFI, Music");
        let one = named(&entries, disk_of, &reference("sda2")).unwrap();
        assert_eq!((one.device.as_str(), one.name.as_str()), ("sda2", "Music"));
        assert_eq!(one.partitions.len(), 1);
        assert!(matches!(
            named(&entries, disk_of, &reference("sdq")),
            Err(DevicesError::NotFound { .. })
        ));
    }

    #[test]
    fn a_name_nothing_has_and_an_ambiguous_label_are_refused_as_the_devices_say() {
        let entries = mac_drive();
        assert!(matches!(
            chosen(&entries, "nothing"),
            Err(ImportRefusal::Device {
                cause: DevicesError::NotFound { .. }
            })
        ));
        let twins = vec![
            part("sdg1", Some("MUSIC"), Some(Filesystem::Exfat), GB),
            part("sdh1", Some("MUSIC"), Some(Filesystem::Exfat), GB),
        ];
        assert!(matches!(
            chosen(&twins, "MUSIC"),
            Err(ImportRefusal::Device {
                cause: DevicesError::Ambiguous { .. }
            })
        ));
    }
}
