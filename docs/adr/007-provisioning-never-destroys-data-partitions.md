# ADR-007: Provisioning never destroys data partitions by accident

## Status
Accepted — 2026-10-26. Amended 2026-12-26 (§5, §8: every partition but an OS-named one is data; Joakim decided, Ludwig question 1115, and 1135 for unnamed and non-GPT partitions) and 2026-12-26 (§11: a drive the plan does not use may be wiped on its own confirmation; Joakim decided, 1135). Also 2026-12-26 (§8: on a drive the plan does not use every partition is data, OS-named ones too; Joakim decided, 1149). For #276.

## Context

A provisioning audit found these paths to data loss:

- stage3 formatted a partition whenever blkid failed or the label mismatched.
- stage2 rewrote the whole GPT with recomputed offsets whenever any entry was
  missing.
- A failed lsblk was treated as an empty disk.
- `force_wipe_partitions` bypassed the layout check.

Together these could shift and reformat /music.

The rule is "never destroy data by accident", not "never": a user must still
be able to deliberately wipe a unit, music and metadata included.

## Decision

1. **A non-empty partition table is never rewritten** unless the user chose
   `WipeAll` (see 10). The on-disk table is the truth; its labels are matched
   by role, not by recomputed sizes.
2. **An empty disk gets the full layout created.** "Empty" means no partitions
   AND no whole-disk signature (ext4, LUKS, LVM, ZFS ...); a disk with a
   signature but no table is refused.
3. **A mismatched layout makes provisioning refuse**, with a typed
   `LayoutError` stating that no data was changed.
4. **Failed reads abort.** A failed sfdisk, wipefs probe or blkid is never
   treated as empty or unlabeled. The table is re-read right before writing.
5. **Data partitions are formatted only if created in this run.** The data
   partitions are the ones the node's profiles declare (ADR-071; MDMA's are
   `metadata` and `music`). An OS partition whose filesystem label is not an
   OS label (`boot`, `root`, `var`) aborts, whatever the label: any other label
   may be someone's data (amended 2026-12-26, Joakim, 1115). A filesystem with
   no label is not protected by this rule (the partition itself is OS-named,
   as stage 2 found or created it).
6. **The format function only accepts OS partitions or newly created data
   partitions**, enforced by type.
7. **`force_wipe_partitions` is replaced by
   `ExistingDataPolicy { Preserve (default), ReinstallOs, WipeAll }`.**
   `ReinstallOs` reformats only boot, root and var.
8. **Data partitions on a different NVMe than the target abort provisioning**,
   also under `WipeAll`: that protects against NVMe enumeration swaps and is
   not a user choice, except through 11. A data partition here is any partition whose GPT name
   is not an OS label, not only the labels the plan declares (amended
   2026-12-26, Joakim, 1115). Unnamed partitions, every partition of an MBR or
   other non-GPT table (which has no names) and a whole-disk signature without
   a table count too (Joakim, 1135). On a drive the plan does not use, every
   partition is data, `boot`, `root` and `var` included: an old system drive
   there needs its own wipe confirmation (Joakim, 1149). An unreadable table
   aborts (rule 4). Only
   a drive with no table and no signature holds no data. Data on a planned
   drive where the plan does not expect it is refused as `UnexpectedData`,
   which a `WipeAll` of that drive resolves. The `WipeAll` confirmation names
   the data that will be lost per drive it repartitions ("Data that will be
   lost on ..."), and only for those drives.
9. **Wiping never happens implicitly.** Only `WipeAll` and the confirmed wipe of
   a drive the plan does not use (11) destroy data.
10. **`WipeAll` is a deliberate, confirmed wipe.** It destroys ALL data on the
    planned target drive(s), music and metadata included, and repartitions with
    the full fresh layout. Safeguards:
    - Offered on the beacon main form ("Wipe drive and provision fresh") and
      on the layout-refused page, but not when the refusal is an unreadable
      disk or data on another drive, where a wipe of the planned drive would
      not help (that drive gets its own offer, 11).
    - The UI lists the existing partitions that will be destroyed and the user
      must type `WIPE`. The route validates the confirmation server-side and
      rejects a wipe request without it.
    - Stage 2 reads the table first (aborting if unreadable), logs every
      partition it will destroy, runs `wipefs -a` on them and the disk, and
      writes with `sfdisk --wipe always --wipe-partitions always`.
    - All partitions are then "created this run", so stage 3 formats them
      through the normal path; `FormatTarget` still refuses pre-existing data
      partitions under every policy.

11. **A drive the plan does not use may be wiped on its own confirmation**
    (amended 2026-12-26, Joakim decided, Ludwig question 1135). When data on
    such a drive stops the run (rule 8), the refusal page offers to wipe that
    drive too, in a block of its own: it lists the drive's partitions and the
    data that will be lost, and the user types `WIPE` in that block's own
    field. The confirmation is bound to that drive's fingerprint. Without it
    the run stays refused; the planned drive's `WipeAll` confirmation never
    covers it.
    - The route parses the device as a whole NVMe disk and the fingerprint as
      one, and accepts the wipe only with its own typed confirmation. Stage 2
      refuses it for a drive the plan uses.
    - A fingerprint covers each drive's path, its identity (sysfs WWID and
      serial) and its partitions, so two identical drives that swapped paths
      after a reboot are told apart. The identity is read from sysfs together
      with each table, never kept from an earlier detection. A drive with no
      identity is never fingerprinted, so it cannot be wiped through a
      confirmation. That includes `WipeAll` of the planned drive: a non-blank
      drive with no identity among the unit's drives stops it, and the page
      says why ("... has no identity ...") rather than that the drives
      changed.
    - Both wipes are bound the same way. The `WipeAll` fingerprint (the unit's
      drives that hold anything) is checked by the route when posted and by
      stage 2 when planning and again in `apply` before any change
      (`WipeAllUnconfirmed`, `WipeAllConfirmationStale`). The other drive's
      fingerprint is checked the same way (`WipeConfirmationStale`).
    - In `apply`, stage 2 first re-reads and checks every drive it is about
      to change (the planned drives must still be writable, the other drive
      must still match). A refusal there leaves all of them untouched. Right
      before each change it reads that drive once more and requires the same
      contents and the same identity (`ChangedSincePlanning`). This is per
      drive, because the set-wide fingerprint no longer holds once the first
      drive has been changed. The other drive is wiped first.
    - The wipe uses `WipeAll`'s path: every partition it destroys is logged,
      then `wipefs -a` runs on each partition and on the disk. That erases the
      filesystem signatures and the partition table (both GPT copies, or the
      MBR). No new table is written, so the drive is left blank.

## Consequences

### Positive
- No accidental path can shift or reformat /music.
- A unit can still be wiped on purpose, from the beacon, without SSH.
- Size constant changes no longer affect existing units.

### Negative
- Old layouts without a boot partition can't be reprovisioned without a wipe
  until an "OS-span relayout" exists. Future work: rewrite only the OS entries
  and keep the data entries byte-identical.
- `WipeAll` is irreversible; the typed confirmation is the only guard.

## Related

- ADR-002 — NVMe boot partition layout
- ADR-006 — `/boot` mount and `ReinstallOs` scope
