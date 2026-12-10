# ADR-048: USB import

## Status

Proposed, 2026-12-07.

- **Builds on:** ADR-039 (mdma-usb, mounting, §12.2 ImportSource and §12.3 session bindings), ADR-019 (inbox layout), ADR-020 (client-owned fact sources, `IngestFile`), ADR-046 (`KnownFiles`, the upload plan).
- **Amends (inline markers in ADR-039):** §3.1 (admin requests), §12.2 (inbox path) and the residual-risk paragraph of the 2026-12-01 amendment; see Consequences.
- **Wanted by:** a beta tester who has music on an external drive and no way to put it on the node but the network.
- **Amended 2026-12-10 (ADR-057).** The drive import has a second kind: `ImportRequest::Plan { device, kind }` with `kind` `music` (the default, everything above) or `rekordbox` (a rekordbox stick, ADR-057). The plan is paged (`ImportRequest::Query { plan_id, view, offset, limit }` → `ImportResponse::Page`), and `Start` takes an optional selection (`None` is everything; the music import ignores it). `ImportPhase` gains `Reading`, `Matching` and `Importing` (and reads an unknown phase as `Unknown`). A rekordbox import unmounts the drive after its last copy, so the drive can be ejected while ingest and facts finish; it still holds the job slot until it ends. Detection and the register refusal of a rekordbox stick are in ADR-057.

## Context

- **A person has a drive of music and wants it in the library.** Today the only ways are the network upload and a recorder card (ADR-039 recordings).
- **ADR-039 §12.2 planned ImportSource on a registered medium, and §12.3 allowed a session binding for "import once".** Neither was built. A tester's drive is plugged in once, so registering it first is a detour.
- **The file system is unknown.** She probably does not know it. A drive from a PC is NTFS, from a Mac HFS+ or APFS, from a phone or camera exFAT or FAT. The node mounts only vfat and exfat (ADR-039 §3).
- **Imports are big and slow.** AIFF to FLAC is the bottleneck. The node has one job slot shared with renders and adoptions.

## Decision

1. **A one-off session import comes first; registration (`Role::Import`) comes later.** The session import registers nothing and writes nothing to the drive: ADR-039 §12.3 session bindings, held in memory for one insertion.
2. **Always plan, then OK. Never auto-import (yet).** An import is `Plan` (read-only, makes no copy), the person reads the plan, then `Start`. Plug-in alone never imports (ADR-039 §3.4, #145).
3. **The pipeline:**
   1. mount read-only, only on an explicit Import request;
   2. walk the drive for audio files;
   3. hash each file, the whole drive before the plan, for a truthful summary (two reads: this, then the copy);
   4. ask the library for `KnownFiles` over local IPC (ADR-046);
   5. plan: new, already in the library, deleted on the node (below);
   6. on OK, copy into `/music/inbox/usb/<name>/<rel>`, hashing while copying, so the copy is verified against the first read;
   7. `IngestFile` per file, writer `mdma-usb`, `Source("usb")` (ADR-020).
4. **The inbox path is `<name>/<rel>`; both are untrusted input from the drive** (an obligation on I3). A registered import keeps `<device-id>` (ADR-039 §12.2); a session import has no id and uses `<name>`.
   - `<name>` is the volume label, sanitized to one path component: no `/`, not `.` or `..`, no NUL or control character, a length cap. With no label it is the kernel name.
   - `<rel>` is normalized and rejected if absolute or if it contains `..`.
   - Drives collide on `<name>` (NO NAME, Untitled, a bare `sda1`). The same `<name>/<rel>` with different content must never overwrite: a name taken by other content gets ` (n)` before the extension (`a (2).flac`); a name holding the same content is reused (the same drive again lands on the same files); nothing is ever replaced (the copy is put in place with a hard link, never a rename). *(Decided in I3: the suffix is per file, not on `<name>`.)*
   - **The walk never follows symlinks.** It uses `symlink_metadata`, opens files with `O_NOFOLLOW`, skips and reports symlinks (ntfs3 reparse points, HFS+ symlinks), and accepts only regular files and directories. The copy re-checks with `fstat` that the opened fd is a regular file.
5. **Deleted on the node is skipped and reported.** A file the library knows by hash and the person bin-deleted is not brought back; the plan lists them.
6. **Resume is re-plan.** A cancelled or failed import keeps no state of its own: the next plan sees what is in the library and the inbox and offers the rest.
7. **The shared job slot blocks renders and adoptions during an import.** Accepted: it is a deliberate, attended act, and one slot keeps the Pi's cores and disk predictable.
8. **A node hash cache (later slice):** `/metadata/usb/hash-cache.json`, keyed by file system UUID, relative path, size and mtime. A drive imported before is not re-read in full for the plan.
9. **File systems for an import.** Read-only always, `nosuid,nodev,noexec`, readable by group `mdma`, the same pin and checks as every mount:

   | blkid type | mounted as | notes |
   |---|---|---|
   | vfat, exfat | vfat, exfat | as before |
   | ntfs | ntfs3 | `fmask`, `dmask`, `iocharset=utf8` |
   | hfsplus | hfsplus | `umask` (no `fmask`/`dmask`), `nls=utf8`, owned by `mdma` |
   | apfs | refused | "APFS drives can't be read on the node; copy the music over the network drive, or reformat as exFAT" |
   | ext2/3/4, btrfs, xfs | refused | a Linux file system: refused for now with a clear message |

   - plain HFS ("hfs") is refused too: "Mac OS Standard (HFS) is too old to read; copy over the network".
   - mdma-admin takes a new request, `MountForImport`, the only way to the widened set. `Mount` (identify, recordings, sync) stays vfat and exfat. The classification (`mount_type_for`, returning a closed `MountType`) is a pure function in `removable_media`, its options a pure function in mdma-admin; a read-write mount of ntfs3 or hfsplus cannot be built.
   - **Import and Eject through the usb source are deliberately reachable over the LAN** (the gateway forwards `Import` and `Devices::Eject`): they are read-only on the drive, a plan comes before an OK, they write only to the inbox, and they unmount only what mdma mounted. The raw admin requests below are not reachable; a per-service ACL (#199) remains the fix for the admin socket itself.
   - An import mount must show `nosymfollow` in the mount table (Linux 5.10): mdma-admin unmounts and refuses the import mount when it does not.
   - **Removable-media admin requests are local-socket only.** The gateway refuses `ListRemovable`, `Mount`, `MountForImport`, `Unmount` and `WriteMarker` from port 5555; mdma-usb reaches mdma-admin directly. A per-service `SO_PEERCRED` ACL on the admin socket is later work (issue #199).
10. **Power.** Recommend a powered drive or a powered hub: a bus-powered disk on the Pi's ports is the #145 lesson (undervoltage while importing).
11. **Reuse.** `KnownFiles` and the plan logic of ADR-046's upload plan move to a shared `library_scan` component (planned) so the upload and the USB import answer "what is new" the same way. Retag facts (what to fix in tags found on the drive) come later with ADR-046 S3b.

## Slices

- **I0:** check the node kernel for `CONFIG_NTFS3_FS` and `CONFIG_HFSPLUS_FS`; verify the hfsplus `uid` override and ntfs3's read-only behaviour on a dirty volume; ask the tester for her drive's file system, size and power.
- **I1:** extract `library_scan` from the upload plan.
- **I2:** ntfs3 and hfsplus read-only on `MountForImport`; the APFS and Linux refusals (this ADR's amendment).
- **I3:** session import: `ImportRequest` Plan / Start / Cancel / Status and `mdma usb import [--dry-run]`. The minimum for the tester.
- **I4:** console Devices: built as ADR-049's E4 (the "Drives" menu entry and page). The import protocol gained `ImportRequest::Dismiss { job }`, the job's `job` and `acknowledged`, and the status answer's `lines` (the CLI's words, said to a screen).
- **I5:** node hash cache. *(Shipped in I3: `/metadata/usb/hash-cache.json`, keyed by file system UUID; a file whose copy did not match its cached hash is forgotten.)*
- **I6:** `Role::Import` registration (ADR-039 §12.2).
- **I7:** retag facts (ADR-046 S3b).

## Eject (added in I3)

`DevicesRequest::Eject { device }` (ADR-039 §4, implemented ahead of U2) makes a medium safe to unplug, from the CLI (`mdma usb eject`) and later the console (I4).

- **Order:** stop the jobs on the medium, release every mount lease, then flush and unmount it through mdma-admin (`Unmount`, local socket only). The answer `Ejected { device, name, power }` means it is safe to unplug; `power` (`done`, `skipped { reason }` or `failed`) says what became of powering the drive off (below).
- **Jobs:** a recorder import of that disk is cancelled (`cancel_and_wait`, the `CardHold` pattern); a drive import on it is cancelled (a waiting plan is given up, a running plan or copy stops at the next file or chunk), and eject waits for it to give the drive back. An import cancelled by eject ends as `Cancelled`, with nothing half-copied; resume is a new plan.
- **Busy:** a job that does not let go within the wait (a step that cannot be interrupted, or a reader of the medium) is the typed `DevicesError::Busy { device, what }`; nothing is unmounted under it.
- **Power off:** after every partition of the drive is unmounted, mdma-usb asks mdma-admin to `PowerOff { disk, diskseq }` (a kernel name, never a path, and the medium that was ejected; local socket only, refused by the gateway like the other removable-media requests), so the device is stopped and disconnected and nobody wonders whether it is safe to pull. On most sticks the LED goes out; the Pi 5 may keep power on the port, so the light is not promised. This is what desktop "power off" (udisks2) does, in two writes: `1` to `/sys/block/<disk>/device/delete` (the kernel detaches the SCSI device, which syncs and stops it), then `1` to the `remove` file of the USB device the disk hangs off (the nearest ancestor with `idVendor`; kernel ABI `sysfs-bus-usb`). The paths come from a pure function of a sysfs root and a disk name (`removable_media::power_off_paths`), tested on a fake tree.
- **Power-off guards (refusals, which are faults):** the disk must be in a fresh scan, so removable and behind USB (never the boot SD card, the NVMe or a fixed disk); the medium in it must be the one that was ejected (`diskseq`); none of its partitions may be mounted anywhere (a disk is not pulled from under a mount) or have another block device stacked on it (dm-crypt, LVM, md); and its USB device must be nothing but the one storage drive: not a hub, only interfaces of class 08, no USB device plugged into it (removing it would take those with it). The files written are canonicalised and checked to be the disk's own SCSI device and USB device. mdma does not remember what it mounted once it is unmounted, so "only what mdma mounted" is not the guard here: an eject is the person's explicit request for that medium, and `diskseq` ties the power-off to it. The gateway refuses `PowerOff` from the LAN.
- **Left on the bus (skips, no fault):** (provisional, pending confirmation) a card reader, recognised by `/sys/block/<disk>/events` containing `media_change`, is not powered off: the eject only unmounts, and the reader stays on the bus so the next card is seen (the DR-40X recorder-card workflow). Also skipped: a USB device with another block device under it that holds a medium (another slot of the reader, a fixed LUN), and, in mdma-usb, an eject of only some of a drive's partitions (the drive is powered off when the ejected partitions are all of it; no call is made otherwise).
- **Power-off failure:** it never fails the eject. The medium is unmounted and still ejected (not mounted again). `power` is `failed` (mdma-usb logs a warning; the admin error names the step, the SCSI delete or the USB remove); the CLI says "ejected; safe to remove (couldn't power it off)" and the console toast the same. `done` says "ejected and powered off; safe to remove"; `skipped` says just "ejected; safe to remove", with the reason in the log, once, on the eject's info line. A node from before power-off answers without the field: read as `failed`.
- **The drive vanishes:** after power-off the kernel removes the disk. The poller sees a removal (the usual "medium removed"), clears the ejected set for it and drops it from the table, so its line disappears from the console and `mdma usb` listings. Plugging it in again makes it appear as a new medium and it is usable at once.
- **Logging:** an eject logs one line (device, label, number unmounted, powered_off); the drive import logs one line each for planning, plan ready (counts), copying (files, bytes), done or cancelled (imported, failed) and a cancel being asked.
- **An import's end:** when an import ends (done, cancelled or failed) it has already unmounted the drive, and the CLI says "you can unplug <label>"; `eject` is for a drive left mounted by a plan that waits, or any other medium.

## Why

- **Session first** serves the tester without a registry entry or a write to her drive.
- **Plan then OK** because an import copies gigabytes onto the node and re-encodes AIFF; a wrong drive should cost nothing.
- **Hash before the plan** so the summary ("412 new, 30 already here") is true, not a guess from names.
- **Widening only on `MountForImport`** keeps the attack surface where the need is: an explicit act on a drive the person chose.

## Alternatives considered

- **Register the drive, then import:** a registry entry and a marker write for a drive seen once. Later, as `Role::Import`.
- **Mount ntfs3 and hfsplus for every plug-in:** every stranger's stick would reach those drivers. Rejected.
- **FUSE drivers (ntfs-3g):** a root FUSE process on untrusted media is more surface, not less. Rejected.
- **Read APFS:** no kernel driver, and a FUSE one is the above again.
- **Auto-import on plug-in:** gated on #145 (ADR-039 §3.4).

## Consequences

- **Amends ADR-039 §3 and its residual-risk paragraph (2026-12-01 amendment).** That paragraph accepted the parser risk of the kernel's exFAT and FAT drivers only. It now also accepts the NTFS (`ntfs3`) and HFS+ (`hfsplus`) drivers, only read-only, only after the checks of ADR-039 §3, and only on an explicit import. Identify, plug-in, recordings and sync are unchanged.
- **The node's kernel must have `CONFIG_NTFS3_FS` and `CONFIG_HFSPLUS_FS`**, built in or as modules mdma-admin's `mount(2)` can load. Until I0 verifies it, an import of an NTFS or HFS+ drive fails with the kernel's "no such device" and the plan says so.
- **HFS+ always keeps the mode the drive stores** (a Mac writes one on every entry); `umask` fills in only what is empty, so a Mac `0600` or `0700` entry is closed to group `mdma`. On kernels with `HFSPLUS_SB_UID`/`HFSPLUS_SB_GID`, an explicit `uid=` or `gid=` overrides the stored owner on every inode, and the HFS+ import mount relies on that: it is owned by the `mdma` user (`uid=<mdma>` instead of 0), so the owner bits give the node read access; it stays `ro,nosuid,nodev,noexec`. If the node's kernel does not override, those entries are reported as unreadable (below). **Verify on the node kernel (I0).**
- **Unreadable is reported, never skipped silently.** The I3 walk counts files and directories that fail with `EACCES` in an "unreadable" bucket of the plan, with Mac instructions: Get Info, Sharing & Permissions, set everyone to Read only, apply to enclosed items.
- **A dirty NTFS volume** (Windows Fast Startup or hibernation) may be refused by `ntfs3` (`EINVAL`) even read-only; the message says to shut the PC down fully (Shift + Shut down) or use Safely Remove. One that does mount may show a stale view of the drive: to be measured in I0.
- **Which partition (I3).** Choose or ask for the music partition: a Mac GPT drive carries an EFI vfat partition, a Windows drive a recovery partition.
- **macOS compressed files (decmpfs) read as 0 bytes.** The plan treats zero-length or undecodable audio as an error, not as an empty file.
- **A mount needs the drive's own power.** Undervoltage during an import is a failed import, not a corrupt one: nothing is written to the drive, and a re-plan resumes.
- **Open:** whether a Linux file system is worth supporting later; the wording of the refusal for a locked or encrypted drive.
