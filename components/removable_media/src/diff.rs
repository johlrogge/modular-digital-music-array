//! What changed between two [`Snapshot`]s (ADR-039 §2.1).

use crate::{KernelName, Snapshot};

/// One change in the removable media.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum Change {
    /// A disk with a medium appeared, or a medium went into a disk that was there empty.
    Inserted(KernelName),
    /// A disk with a medium went away, or its medium did.
    Removed(KernelName),
    /// A medium is there before and after, but its size, `diskseq` or partitions differ: swapped
    /// between two polls.
    MediumChanged(KernelName),
    /// The same medium, laid out the same, but what udev says of its partitions differs: udev
    /// finished probing it, or probed it again. Worth identifying the medium again, but not a
    /// medium change, so it never cancels an import.
    Probed(KernelName),
}

/// The changes from `before` to `after`, by disk name: removals, then insertions, then changed
/// media, then probed ones, each in name order. A snapshot holds only disks with a medium, so one
/// rule covers a reader being plugged in and a card being slid in.
pub fn diff(before: &Snapshot, after: &Snapshot) -> Vec<Change> {
    let removed = before
        .0
        .keys()
        .filter(|name| !after.0.contains_key(*name))
        .cloned()
        .map(Change::Removed);
    let inserted = after
        .0
        .keys()
        .filter(|name| !before.0.contains_key(*name))
        .cloned()
        .map(Change::Inserted);
    let changed = after
        .0
        .iter()
        .filter(|(name, medium)| {
            before
                .0
                .get(*name)
                .is_some_and(|old| !old.is_same_medium(medium))
        })
        .map(|(name, _)| Change::MediumChanged(name.clone()));
    let probed = after
        .0
        .iter()
        .filter(|(name, medium)| {
            before
                .0
                .get(*name)
                .is_some_and(|old| old.is_same_medium(medium) && old.facts != medium.facts)
        })
        .map(|(name, _)| Change::Probed(name.clone()));
    removed
        .chain(inserted)
        .chain(changed)
        .chain(probed)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake_sysfs::FakeSysfs;
    use crate::sysfs::{snapshot, Medium};
    use crate::{Filesystem, FsUuid, UdevFacts, VolumeLabel};
    use pretty_assertions::assert_eq;
    use proptest::prelude::*;

    fn name(text: &str) -> KernelName {
        KernelName::new(text).unwrap()
    }

    #[test]
    fn nothing_changed_is_no_changes() {
        let snap = Snapshot::of([("sda", 100, &["sda1"][..])]);
        assert_eq!(diff(&snap, &snap), []);
        assert_eq!(diff(&Snapshot::default(), &Snapshot::default()), []);
    }

    #[test]
    fn a_new_disk_is_inserted_and_a_gone_one_removed() {
        let empty = Snapshot::default();
        let one = Snapshot::of([("sda", 100, &["sda1"][..])]);
        assert_eq!(diff(&empty, &one), [Change::Inserted(name("sda"))]);
        assert_eq!(diff(&one, &empty), [Change::Removed(name("sda"))]);
    }

    #[test]
    fn a_swapped_medium_is_changed() {
        let before = Snapshot::of([("sda", 100, &["sda1"][..])]);
        let other_size = Snapshot::of([("sda", 200, &["sda1"][..])]);
        let other_parts = Snapshot::of([("sda", 100, &["sda1", "sda2"][..])]);
        assert_eq!(
            diff(&before, &other_size),
            [Change::MediumChanged(name("sda"))]
        );
        assert_eq!(
            diff(&before, &other_parts),
            [Change::MediumChanged(name("sda"))]
        );
    }

    #[test]
    fn a_card_of_the_same_size_swapped_within_one_poll_is_seen_by_its_diskseq() {
        let disk = |seq| {
            Snapshot::from_disks([(
                name("sda"),
                100,
                vec![name("sda1")],
                Some(crate::DiskSeq::new(seq)),
            )])
        };
        assert_eq!(diff(&disk(7), &disk(7)), []);
        assert_eq!(
            diff(&disk(7), &disk(8)),
            [Change::MediumChanged(name("sda"))]
        );
    }

    #[test]
    fn a_change_in_udev_facts_alone_is_probed_and_not_a_changed_medium() {
        let sda = || {
            (
                name("sda"),
                100,
                vec![name("sda1")],
                Some(crate::DiskSeq::new(7)),
            )
        };
        let probed = Snapshot::from_disks([sda()]).with_udev_facts(
            &name("sda1"),
            UdevFacts {
                fs: Some(crate::Filesystem::Exfat),
                ..UdevFacts::default()
            },
        );
        let unprobed = Snapshot::from_disks([sda()]);
        assert_eq!(diff(&unprobed, &probed), [Change::Probed(name("sda"))]);
        // And back: the database is missing for one poll.
        assert_eq!(diff(&probed, &unprobed), [Change::Probed(name("sda"))]);

        // A new medium is a changed one, whatever udev says of it.
        let other = Snapshot::from_disks([(
            name("sda"),
            100,
            vec![name("sda1")],
            Some(crate::DiskSeq::new(8)),
        )]);
        assert_eq!(diff(&probed, &other), [Change::MediumChanged(name("sda"))]);
    }

    #[test]
    fn changes_come_removals_first_then_insertions_then_changes() {
        let before = Snapshot::of([
            ("sda", 1, &[][..]),
            ("sdb", 1, &[][..]),
            ("sdd", 1, &[][..]),
        ]);
        let after = Snapshot::of([
            ("sdb", 2, &[][..]),
            ("sdc", 1, &[][..]),
            ("sdd", 1, &[][..]),
        ]);
        assert_eq!(
            diff(&before, &after),
            [
                Change::Removed(name("sda")),
                Change::Inserted(name("sdc")),
                Change::MediumChanged(name("sdb")),
            ]
        );
    }

    #[test]
    fn a_card_going_in_and_out_of_a_reader_is_seen_through_sysfs() {
        let sys = FakeSysfs::new();
        let nothing = snapshot(&sys.roots()).unwrap();

        // The reader is plugged in with a card.
        sys.usb_disk("sda", "058f:6335", None, true, 1000);
        sys.partition("sda", "sda1", 900);
        let with_card = snapshot(&sys.roots()).unwrap();
        assert_eq!(diff(&nothing, &with_card), [Change::Inserted(name("sda"))]);

        // The card is taken out: the reader stays, empty.
        sys.eject_medium("sda");
        let empty_reader = snapshot(&sys.roots()).unwrap();
        assert_eq!(
            diff(&with_card, &empty_reader),
            [Change::Removed(name("sda"))]
        );

        // The reader is unplugged.
        sys.unplug("sda");
        let unplugged = snapshot(&sys.roots()).unwrap();
        assert_eq!(unplugged, Snapshot::default());
        assert_eq!(diff(&empty_reader, &unplugged), []);
    }

    /// Which facts: an optional filesystem, label and uuid, each from a small alphabet.
    type FactsSeed = (u8, u8, u8);

    fn facts_seed() -> impl Strategy<Value = FactsSeed> {
        (0u8..3, 0u8..3, 0u8..3)
    }

    fn facts_of((fs, label, uuid): FactsSeed) -> UdevFacts {
        UdevFacts {
            fs: match fs {
                0 => None,
                1 => Some(Filesystem::Exfat),
                _ => Some(Filesystem::Vfat),
            },
            label: (label > 0).then(|| VolumeLabel::new(format!("L{label}"))),
            uuid: (uuid > 0).then(|| FsUuid::new(format!("U{uuid}"))),
        }
    }

    /// The facts of the devices `disk` has, `seeds[i]` for the i-th.
    fn facts_for(
        disk: &str,
        parts: usize,
        seeds: &[FactsSeed],
    ) -> std::collections::BTreeMap<KernelName, UdevFacts> {
        let devices: Vec<String> = if parts == 0 {
            vec![disk.to_string()]
        } else {
            (1..=parts).map(|i| format!("{disk}{i}")).collect()
        };
        devices
            .into_iter()
            .zip(seeds)
            .map(|(device, seed)| (KernelName::new(device).unwrap(), facts_of(*seed)))
            .collect()
    }

    fn arbitrary_disks() -> impl Strategy<Value = Vec<(String, u64, usize, Vec<FactsSeed>)>> {
        proptest::collection::btree_map(
            "sd[a-e]",
            (
                1u64..4,
                0usize..3,
                proptest::collection::vec(facts_seed(), 3),
            ),
            0..5,
        )
        .prop_map(|disks| {
            disks
                .into_iter()
                .map(|(disk, (sectors, parts, seeds))| (disk, sectors, parts, seeds))
                .collect()
        })
    }

    fn snapshot_of(disks: &[(String, u64, usize, Vec<FactsSeed>)]) -> Snapshot {
        Snapshot(
            disks
                .iter()
                .map(|(disk, sectors, parts, seeds)| {
                    (
                        KernelName::new(disk).unwrap(),
                        Medium {
                            sectors: *sectors,
                            diskseq: None,
                            facts: facts_for(disk, *parts, seeds),
                        },
                    )
                })
                .collect(),
        )
    }

    fn arbitrary_snapshot() -> impl Strategy<Value = Snapshot> {
        arbitrary_disks().prop_map(|disks| snapshot_of(&disks))
    }

    proptest! {
        #[test]
        fn snapshots_that_differ_only_in_facts_are_probed_where_the_facts_differ(
            disks in arbitrary_disks(),
            other in proptest::collection::vec(facts_seed(), 3),
        ) {
            let before = snapshot_of(&disks);
            let reseeded: Vec<_> = disks
                .iter()
                .map(|(disk, sectors, parts, _)| (disk.clone(), *sectors, *parts, other.clone()))
                .collect();
            let after = snapshot_of(&reseeded);
            let expected: Vec<_> = before
                .0
                .iter()
                .filter(|(disk, medium)| medium.facts != after.0[*disk].facts)
                .map(|(disk, _)| Change::Probed(disk.clone()))
                .collect();
            prop_assert_eq!(diff(&before, &after), expected);
        }

        #[test]
        fn applying_the_changes_to_before_names_exactly_the_disks_of_after(
            before in arbitrary_snapshot(),
            after in arbitrary_snapshot(),
        ) {
            let mut disks: std::collections::BTreeSet<_> = before.disks().cloned().collect();
            for change in diff(&before, &after) {
                match change {
                    Change::Removed(name) => prop_assert!(disks.remove(&name)),
                    Change::Inserted(name) => prop_assert!(disks.insert(name)),
                    Change::MediumChanged(name) | Change::Probed(name) => {
                        prop_assert!(disks.contains(&name))
                    }
                }
            }
            prop_assert_eq!(disks, after.disks().cloned().collect());
        }

        #[test]
        fn a_snapshot_never_differs_from_itself(snap in arbitrary_snapshot()) {
            prop_assert_eq!(diff(&snap, &snap), Vec::new());
        }
    }
}
