//! What changed between two [`Snapshot`]s (ADR-039 §2.1).

use crate::{KernelName, Snapshot};

/// One change in the removable media.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum Change {
    /// A disk with a medium appeared, or a medium went into a disk that was there empty.
    Inserted(KernelName),
    /// A disk with a medium went away, or its medium did.
    Removed(KernelName),
    /// A medium is there before and after, but its size or partitions differ: swapped between
    /// two polls.
    MediumChanged(KernelName),
}

/// The changes from `before` to `after`, by disk name: removals, then insertions, then changed
/// media, each in name order. A snapshot holds only disks with a medium, so one rule covers a
/// reader being plugged in and a card being slid in.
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
        .filter(|(name, medium)| before.0.get(*name).is_some_and(|old| old != *medium))
        .map(|(name, _)| Change::MediumChanged(name.clone()));
    removed.chain(inserted).chain(changed).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake_sysfs::FakeSysfs;
    use crate::sysfs::snapshot;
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

    fn arbitrary_snapshot() -> impl Strategy<Value = Snapshot> {
        proptest::collection::btree_map("sd[a-e]", (1u64..4, 0usize..3), 0..5).prop_map(|disks| {
            Snapshot(
                disks
                    .into_iter()
                    .map(|(disk, (sectors, parts))| {
                        let partitions = (1..=parts)
                            .map(|i| KernelName::new(format!("{disk}{i}")).unwrap())
                            .collect();
                        (KernelName::new(disk).unwrap(), (sectors, partitions, None))
                    })
                    .collect(),
            )
        })
    }

    proptest! {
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
                    Change::MediumChanged(name) => prop_assert!(disks.contains(&name)),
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
