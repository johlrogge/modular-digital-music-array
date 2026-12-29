---
status: open
roadmap: onboarding
---

# The beacon knows nothing about music: node profiles

Step (a) of the beacon survey (Ludwig question 983), approved by Joakim (question 984: step (a) now, step (b), the move to its own repo `void-beacon`, when home automation starts; Ludwig task 985).

The beacon's stage5 configures MDMA itself: pipewire, the `/music` chown, the bandcamp seed, `TARGET_PACKAGES`, the music/metadata/cache partitions, the repo URL and the hostname. Make it generic:

- pipewire, `/music` and the bandcamp seed move into the INSTALL scripts of mdma-audio, mdma-bandcamp and mdma-admin.
- mdma-bandcamp becomes optional, like mdma-usb and mdma-share: a profile lists its required packages and its optional ones.
- What a node gets (required and optional packages, data partitions as `Os | Data(label)`, xbps repo) comes from node profiles, data files shipped by xbps packages (ADR-038, #88). A node has a list of profiles (a Pi may be a music player and a home-automation server at once); the beacon merges them and refuses conflicts (two profiles claiming one partition label). A profile has no hostname: the node's name is entered in the form, as today. The profile parses into types; the stages take it as input (the same seam as #57).

Kept unchanged, for SD cards and nodes in the field: the package name `beacon`, versions above 0.67.1, the GitHub Pages channel, `10-mdma.conf` owned by `beacon`, the partition labels, the hostname `welcome-to-mdma` (the beacon's own name, now a build parameter of the beacon image, which MDMA builds as `welcome-to-mdma`), the users `admin` and `mdma`, and the mounts `/boot`, `/music`, `/metadata`.

#133 (the beacon uses the console's visual language) stays; for the later split it is planned through utsikt (shared tokens).

## Done when

- The beacon's code names no music path, package or service; a provisioning with the MDMA profile produces the same system as today (tests in memory compare the plans).
- Merging two profiles, and refusing a conflict, is tested.
- Zero installed profiles are refused before any disk is touched.
- `just check`, `just test`, `just lint` pass. Nothing reaches a Pi without Joakim's yes.

## Decided (Joakim, Ludwig question 986)

- A node with zero installed profiles is refused before any disk is touched.
- The MDMA-303 layout is removed.
- `beacon` depends on `mdma-node-profile` until the split.
- The `chown -R /music` in the INSTALL scripts is filed as #281 (INSTALL chowns the whole library on upgrade).

Clarified (Joakim, Ludwig question 1044):

- A profile has no hostname. The node's name is entered in the form as today. `welcome-to-<name>` is the beacon's own name when it goes online, chosen by the project that packages its beacon image: MDMA builds `welcome-to-mdma`, a home-automation project named housebandit would build `welcome-to-housebandit`. It is a build parameter of the beacon image, not part of a profile.
- mdma-bandcamp becomes optional, like mdma-usb and mdma-share. A profile lists required packages and optional ones. All of MDMA's and the beacon system's optional void packages could be offered for install in the beacon already.

For S2: the beacon offers no optional package today. stage5 installs the fixed `TARGET_PACKAGES` list (bandcamp among them) and names neither mdma-usb nor mdma-share. Optional packages are offered only after provisioning, on the console's Updates page ("Optional plugins", `GET /api/plugins`, mdma-admin's `install-plugin`; ADR-038 §6.2): those are the packages tagged `tags="mdma-plugin"` in their template (mdma-capture, mdma-usb, mdma-share). The xbps tag is the existing marker the beacon could list from.

## S1 built (2026-12-25, `feature/beacon-music-into-packages`, merged c25d0e5e)

Packaging only; the beacon's behaviour is unchanged (its code stays for the nodes in the field, S2 removes it).

- mdma-audio ships `/etc/sv/pipewire/run` in `files/rootfs/` (not `files/pipewire/`, which would add a generated `log/run` the service never had), byte-equal to what stage5's `setup_pipewire_service` writes. Its INSTALL already links the wireplumber drop-in and enables the service. Revision 2.
- mdma-library's INSTALL creates `/music/by-artist`. `/music/downloads` is already created by mdma-bandcamp's INSTALL (its staging directory), so it stays there. Revision 2.
- stage5's run script is the constant `PIPEWIRE_RUN_SCRIPT`; the test `pipewire_run_script_matches_the_one_mdma_audio_ships` compares it with the packaged file (`include_str!`), so the two can't drift until S2.
- `/etc/sv/pipewire/run` goes from no xbps owner to mdma-audio. xbps 0.60.6, tried locally on a rootdir (not a Pi), overwrites an existing unowned file silently on install (it is not a `conf_files` entry, so no `.new-…`). The beacon then writes the same bytes. Removing mdma-audio now removes the file, so its new REMOVE drops the `/var/service/pipewire` and `/var/service/mdma-audio` links (not on an update), as mdma-admin's does. devops checks the upgrade on stage2.

## S2 built (2026-12-25, `feature/node-profiles`, not merged)

Node profiles, ADR-071 (proposed; decided points are Joakim's, 984, 986, 1044).

- Format: `/usr/share/beacon/profiles.d/<name>.toml` with `packages` (required), `services`, `repository` (written as `/etc/xbps.d/10-<name>.conf`), `[[optional_package]]` (`name`, `checked` for pre-checked, `services` enabled only when chosen) and `[[user]]` (`name`, `groups`, `shell`). Unknown fields are refused. No hostname, no partitions yet (S3: a `[[partition]]` table).
- The new srcpkg `mdma-node-profile` (data only: `config_only=yes`, and the new `no_service=yes`) ships `mdma.toml`. `beacon` depends on it (revision 2).
- The pure component `node_profile` parses into typed names, merges profiles (order-independent) and refuses: zero profiles, one profile twice, a user with other groups or shell, a package required in one profile and optional in another, an optional package declared differently. `select` turns the merge and the form's choice into a `NodeInstall`, and refuses a choice not offered.
- The beacon reads `profiles.d` at runtime (`--profiles-dir`, default `/usr/share/beacon/profiles.d`). Without a usable profile the page shows why and no form; a post is refused before any stage runs and before the drives are read. The form offers each optional package as a checkbox; the wipe override re-posts the choice. `build_provisioning_plan` and stage 5 take the `NodeInstall` as an argument.
- Stage 5 names no MDMA package, service, user, path or repository (a test reads its source). It keeps the base system: `admin`, the Void base packages and the base services (`agetty-ttyAMA10`, `socklog-unix`, `sshd`, `dhcpcd`, `dbus`, `avahi-daemon`, `wpa_supplicant` with wifi).
- Tests in memory: `mdma.toml` with the defaults gives exactly the former `TARGET_PACKAGES`, services, `useradd` lines and `10-mdma.conf` (captured as literals before the constants were deleted); unchecking bandcamp drops its package and service.
- Removed from the beacon, each now in a package: `setup_pipewire_service` (mdma-audio's `files/rootfs/etc/sv/pipewire/run`, 0755, and its INSTALL's wireplumber drop-in; S1's drift test went with the constant), `setup_music_directory` (`/music/inbox` and `/music/by-artist` by mdma-library's INSTALL, `/music/downloads` and `/music/inbox` by mdma-bandcamp's, chowned there), `seed_bandcamp_config` (mdma-bandcamp's INSTALL), and the `/var/log/<package>` directories (every MDMA package's INSTALL makes its own). Without bandcamp chosen there is no `/music/downloads`; nothing else uses it.
- `verify-packages.sh` fails when `beacon` depends on no package with a profile; the SD image build fails when its rootfs has no profile.
- Later slice, not done: `welcome-to-mdma` as a build parameter of the beacon image.

After review (same branch):

- The beacon's self-update updates `beacon` and every installed package owning a file in `profiles.d` (`xbps-query -o`), so an SD card gets a newer profile; the dry run notices a profile-only update. Tested in memory through the `Host` seam of `network_fallback`.
- mdma-audio's WirePlumber drop-in link and mdma-bandcamp's default `bandcamp.conf` copy now exit 1 with a message on failure (no other INSTALL exited nonzero before; they warn as `<package>: ...` on stderr, which these follow). Revisions: mdma-audio 3, mdma-bandcamp 2. #281's chown is unchanged. mdma-playback's INSTALL still has its own, redundant, `|| true` copy of the WirePlumber link.
- `admin` is reserved at merge (`merge(profiles, reserved)`), shown on the index page; stage 5's check is gone.
- A refused POST answers with an error status: no profile 503, drives changed or layout refused 409.

Later slices:

- S3: partitions in the profile, and the removal of the MDMA-303 layout (986): `UnitType::Mdma303` (`types.rs`), its arm in `stage1_validate.rs:32` and its layout in `stage2_partition.rs:629`.
- S4: when provisioning stage2 (`mdma-stage2.local`), its log must show the packages' INSTALL lines running in the chroot (the pipewire service, the WirePlumber link, `/music`, `bandcamp.conf`), since the beacon no longer does those steps itself.

S2 merged (2026-12-25, develop 2eeaf642). For S4 to check on a card, from the review (read in the xbps source, not run on 0.60): the exit status of `xbps-query -o '<dir>/*'` when nothing matches, and of `xbps-install -n -u beacon <profile packages>` when all are up to date (`mdma-pkg` documents 17 for `-un` with nothing to do; if named targets also give 17, "up to date" would read as "Update check failed"). A failed INSTALL on a field node: #282.

## Held out of develop (2026-12-25, Joakim, Ludwig message 1081)

"Make sure the beacon changes go in a separate release. We need the UI revamp done and released on prod before changing the beacon." S1 and S2 were merged into develop and then reverted there (the reverts of c25d0e5e and 2eeaf642). The work lives on `feature/beacon-profiles` (develop as of 8603a512, both merges included); S3 and later slices merge into that branch, not develop. After the UI revamp's release reaches production, `feature/beacon-profiles` comes back into develop (reverting the two reverts) for a release of its own. The stage2 packages from S1 (mdma-audio and mdma-library 0.67.1_2, Ludwig question 1054) stay installed there; they hold the same bytes as before.

## S3 built (2026-12-25, `feature/profile-partitions`, not merged)

Joakim moved the beacon work to a release of its own, after the UI revamp is on production (1081): S1 and S2 are reverted on develop (0a7e3022) and live on `feature/beacon-profiles`. S3 is based on develop at 8603a512 (S2 included) and merges into `feature/beacon-profiles`, not develop.

- Format (ADR-071 §9): `[[partition]]` with `label`, `mount` and either `fixed_gb = N` or `rest = { min_gb = N }`; unknown fields refused. Typed in `node_profile` as `DataPartition { PartitionLabel, MountPath, DataSize }`. A mount is one top-level directory, never a system one (`/usr`, `/var`, `/boot`, ...); a label is what ext4 allows (16 bytes).
- Merging refuses, typed: one label twice, one mount twice (also within one profile), two rest partitions, and the beacon's OS labels `boot`, `root`, `var` (reserved, like `admin`). Fixed partitions come in profile-name and file order, the rest partition last.
- The beacon: `MountPoint = Os(Boot | Root | Var) | Data(DataPartition)`. Stage 2's action takes the profiles' partitions (`PartitionDrivesAction { data }`, from the `NodeInstall`); the data-on-another-drive scan and stage 3's "OS partition carries a data label" use the plan's data labels instead of a fixed list. A test (`the_disk_stages_name_no_data_partition`) reads the non-test code of stages 1-4 and 6, the shared types and `block_devices.rs`: none says music, metadata, cache or 303. The index page and the layout errors say "the data partitions".
- `mdma.toml` declares `metadata` (12 GB, `/metadata`) then `music` (rest, min 200 GB, `/music`). The partition-table tests (`two_drive_size_based_assignment`, `single_drive_partitioning`, `music_capacity_at_threshold`, `just_below_threshold_keeps_dedicated`, `realistic_scenario_equal_drives`), the reconcile tests, `render_fstab_golden` and `root_is_mounted_before_boot` take the shipped profile as input; none of their expected tables or lines changed.
- MDMA-303 removed (986): `UnitType::Mdma303`, its stage 1 arm and stage 2 layout (root, var, cache), the `cache` mount point, its form option, and the tests that existed only for it (`cache_label_counts_as_data`, the cache cases of the mount-point and role tests). Under the 1115 rule (after review, below) a "cache" label still counts as data: on another drive it stops provisioning, and an OS partition labelled "cache" is never reformatted.
- Open, kept as before: `min_gb` is checked only on a single drive (0.67.1 checked its 200 GB only there); a two-drive node with a small rest partition is not refused. The boot partition is not counted when sizing the rest partition, as before. A profile without a rest partition leaves the rest of the drive, and any second drive, unpartitioned. No SD-only unit exists in the beacon (stage 1 requires NVMe), so a profile's partitions never land on an SD card.

After review (same branch, 2026-12-26):

- Protect every non-OS label on any drive (Joakim, Ludwig question 1115; ADR-007 §5 and §8 amended, decided). Any partition whose GPT name is not `boot`, `root` or `var` counts as data: found on another NVMe it stops the run, `WipeAll` included. Stage 3 never formats an OS partition whose filesystem label is not an OS label. An unnamed partition, or a filesystem with no label, carries no label and is treated as before. The `WipeAll` confirmation now says "Data that will be lost on <drive>: <labels>". This replaces S3's "the plan's data labels" (the helper is gone, so no plan-label method was needed). One decide-format row changed with it: an OS partition labelled "oops" now aborts where it was reformatted. The "cache" row aborts again.
- The source scan cut each file at its first `#[cfg(test)]`, and in `types.rs` that is a test helper at line 257. It now cuts at the test module and checks that more than 50 lines were scanned. Shown: a "Music" put into `OsMount`'s docs made it fail ("types.rs names music"). Stage 5's scan uses the same cut.
- `beacon` (revision 3) depends on `mdma-node-profile>=0.67.1_2` (revision 2, the first with `[[partition]]`). `verify-packages.sh` fails when the minimum isn't the profile package's current version and revision.
- `/home` is refused as a mount.
- ADR-071 §9 records that a later profile whose name sorts first and declares a fixed partition reorders the layout; an existing node then gets a Mismatch refusal.

Joakim, Ludwig question 1135 (same branch, 2026-12-26; ADR-007 §8 and the new §11, decided):

- Protect unnamed partitions too. Data is now every partition not named boot, root or var: unnamed GPT partitions ("unnamed partition <node>"), every partition of an MBR or other non-GPT table (sfdisk gives those no name), and a whole-disk signature without a table. They count in the cross-drive scan and in the "data that will be lost" lists. An unreadable table still aborts. Only a drive with no table and no signature holds no data. Data on a planned drive where the plan doesn't expect it (an unnamed partition, say) is refused as `UnexpectedData`, which Wipe all of that drive resolves; before, it came out as `DataOnOtherDrive` with no wipe offered.
- Offer to wipe that drive too, after its own confirmation. When data on a drive the plan doesn't use stops the run, the refusal page gets one more confirmation block, `#wipe-other`. It lists that drive's partitions and its data that will be lost, and the user types WIPE in its own field. It posts `wipe_other_device` and `wipe_other_fingerprint` (that drive's fingerprint) and re-posts the user's own policy. Without the confirmation the run stays refused, and Wipe all alone never covers that drive.
  - Stage 2 refuses it for a planned drive (`WipeOfPlannedDrive`) and for a drive that changed (`WipeConfirmationStale`). It checks when planning, and again in `apply` before any drive is written, after re-reading the table.
  - The wipe is Wipe all's own `wipe_signatures`: `wipefs -a` on each partition, then on the disk. That erases the filesystem signatures and the partition table. No new table is written, so the drive is left blank.
  - The form fields re-posted by both blocks moved into `templates/repost_fields.html`.
  - The "Data that will be lost" line appears only for the drives that a wipe repartitions (`repartitioned_drives`, which shares stage 2's rest-on-secondary rule).

After the 1135 review, and Joakim's 1149 (same branch, 2026-12-26):

- "On a drive the plan doesn't use, every partition is data" (Joakim, 1149; ADR-007 §8). On an unused drive, `boot`, `root` and `var` count as data too, so an old MDMA system drive in the unused slot stops even a Wipe all. The page offers it for a wipe of its own, listing all of its partitions as lost. An empty drive in that slot still passes. On the planned drives the 1115/1135 rules are unchanged.
- The fingerprint now holds each drive's identity: the sysfs `wwid` and `device/serial`, read every time the table is read. `NvmeDrive` has the field too. A drive with neither is refused (`NoIdentity`) and never fingerprinted. Two drives that are identical except for their identity get different fingerprints, and a confirmation for one is refused on its twin at the same path.
- `apply` decides every change first (`decide_writes`): it re-reads the planned drives and the other drive and checks them all, then makes the changes, re-checking each drive right before its own change. A planned drive that is no longer writable refuses the run before the other drive is wiped.
- `OtherDriveWipe` holds parsed types: `NvmeDisk` (a whole NVMe disk only) and `DrivesFingerprint` (16 hex digits).
- `repartitioned_drives` builds the plan (`plan_layout`) and reads its drives, so the drive-choice rule lives only in stage 2. When no plan can be made, it reports none.
- Final review fixes:
  - A Wipe all refused because the scan failed (for example, a drive with no identity) now shows the scan's reason as its notice, not "the drives changed".
  - Stage 2 binds Wipe all to the user's fingerprint as well (`wipe_all_fingerprint` in the config). It checks it when planning and in `apply` before any change; each step then rechecks its own drive's contents and identity.
  - The identity is read only with each table (the `NvmeDrive` field is gone).

## S3 merged into `feature/beacon-profiles` (2026-12-26, 98127ae2)

Left for later, from the last review: `decide_writes` reads the drives again, apart from the scan `check_wipe_all` just compared, so a change in the microseconds between those two reads would become the decided state. Deriving the steps from that same scan closes it; not reachable today (no hot-plug, no other writer). For S4 on stage2 (Joakim's yes needed): a read-only `cat /sys/block/nvme0n1/wwid`, the INSTALL lines in the provisioning log, and the two xbps exit statuses noted above.

## Checked on stage2 (2026-12-27, Joakim, Ludwig message 1419)

Joakim checked #276 on stage2. The work stays on `feature/beacon-profiles` until the UI revamp's release reaches production (1081), then comes back into develop for a release of its own.

Where it stands (2026-12-28): checked on stage2 (1419) and held by Joakim's 1081 until the UI revamp's release is on production. That release is 0.68.1 (0.68.0 never built). Once production runs 0.68.1, `feature/beacon-profiles` comes back into develop (reverting the reverts, then S3/S4) for a release of its own; the coordinator does that merge.

## Back in develop (2026-12-28, Joakim, Ludwig 1578)

Production runs 0.68.1, so S1 and S2 come back into develop on `feature/beacon-profiles-return`: the revert 0a7e3022 is reverted. Templates follow today's 0.68.1: beacon, mdma-audio, mdma-bandcamp and mdma-library at 0.68.1_2 (their package contents change again), mdma-node-profile new at 0.68.1_1; mdma-capture and mdma-usb change only a comment and stay 0.68.1_1. S3 (on `feature/beacon-profiles`) and S4 are not in this branch.

## S3 back in develop (2026-12-28, `feature/beacon-partitions-return`)

S3 comes back into develop by merging `feature/beacon-profiles` (0d041f3c..2311819e, with the merge 98127ae2 of `feature/profile-partitions`) into a branch off develop. S1 and S2 keep develop's 0.68.1 state. S3 changes the contents of two packages again, so they go past develop's revisions: beacon 0.68.1_3, mdma-node-profile 0.68.1_2 (the first at 0.68.1 with `[[partition]]`); beacon depends on `mdma-node-profile>=0.68.1_2` (the 0.67.1_2 minimum above was the old branch's).

Where it stands (2026-12-28): S1, S2 and S3 are in develop at 0.68.1 (beacon _3, mdma-node-profile _2; mdma-audio, mdma-bandcamp, mdma-library _2). Left: S4 (a provisioning log on stage2 showing the packages' INSTALL lines; the exit codes of `xbps-query -o` with no match and `xbps-install -n -u` when up to date; a read-only `cat /sys/block/nvme0n1/wwid`), and the `decide_writes` re-read noted under S3's merge. Joakim's 1419 check on stage2 ran S1+S2 only (Ludwig 1618), so S3 has not run on hardware; S4 covers it. Merged into develop as 78269e9e.

S4 order (Joakim, Ludwig 1660): finish #250 and the utsikt migration (#262) first and release that; then Joakim builds a new beacon card and stage2 is reprovisioned from it.

## S4 checks on stage2, read-only (2026-12-29, on 0.69.1)

- Drive identity: `/sys/block/nvme0n1/wwid` is `eui.00000000000000000026b7384466bf05`, `device/serial` `50026B7384466BF0` (trailing spaces, trimmed by `DriveIdentity::from_sysfs`). Both non-empty, as `read_identity` (`projects/mdma-beacon/src/block_devices.rs:287-291`) needs.
- `xbps-query -o '<dir>/*'` with no match exits 0 with no output (xbps 0.60), so `update_targets` (`projects/mdma-beacon/src/update.rs:134-150`) reads it as no owners and updates only `beacon`. Not an error today; open: whether a profiles directory no package owns should say so instead of updating `beacon` alone.
- `xbps-install -n -u <named targets>` when all are up to date exits 0 with "Package 'x' is up to date." on stderr (17 is the no-target "nothing to do"), and `classify_dry_run` (`update.rs:212-240`) reads it as `UpToDate`. A missing package exits 2 and reads as `Failed`. So "up to date" does not read as "Update check failed".

Left for S4: the provisioning log from Joakim's new beacon card (0.69.1) showing the packages' INSTALL lines in the chroot.
