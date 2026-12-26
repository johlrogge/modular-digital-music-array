# ADR-071: Node profiles

## Status

Proposed, 2026-12-25. Decided points are Joakim's (984, 986, 1044); the rest is a proposal. Step (a) of the beacon survey: Ludwig question 983, approved in question 984 (step (a) now; step (b), the beacon in its own repository `void-beacon`, when home automation starts). The decisions in question 986 and the clarifications in question 1044 are Joakim's. Issue #276 (the beacon knows nothing about music).

- **Builds on:** ADR-038 (optional packages and the `mdma-plugin` tag, §6.2), #88 (extensible node: optional packages chosen at provisioning).
- **Amends:** ADR-038 §6.2 ("Provisioning does not install it"): provisioning now offers MDMA's optional packages as checkboxes, unchecked except mdma-bandcamp. ADR-038 §6.4's provisioning item (split `TARGET_PACKAGES`, seed bandcamp only when chosen) is done by this ADR. ADR-007 §5 and §8 (amended 2026-12-26: every label but an OS label is data, Joakim, 1115).

## Context

- The beacon's stage 5 configured MDMA itself: the package list (`TARGET_PACKAGES`), the services, the `mdma` user, the repository URL, pipewire, the `/music` directories and the bandcamp seed. A beacon for another project (home automation) would have to fork it.
- What a package needs on the node belongs in the package (S1 of #276 moved pipewire, `/music/by-artist` and the bandcamp seed into the INSTALL scripts and files of mdma-audio, mdma-library and mdma-bandcamp).
- A Pi may run more than one project at once, a music player and a home-automation server.

## Decision

### 1. A profile is a data file shipped by a package

- `/usr/share/beacon/profiles.d/<name>.toml`, installed by an xbps package (ADR-038's layering: data, not code).
- MDMA's is `mdma.toml`, in the package `mdma-node-profile` (data only: no binary, no service). `beacon` depends on `mdma-node-profile` until the split (986).
- The beacon reads the directory at runtime, every time the form is shown or posted.

### 2. The format

```toml
packages = ["mdma-acid", "mdma-library"]          # required
services = ["mdma-acid", "mdma-library"]          # runit services enabled on the node
repository = "https://example.org/aarch64"        # optional; /etc/xbps.d/10-<profile>.conf

[[optional_package]]                              # a checkbox in the provisioning form
name = "mdma-bandcamp"
checked = true                                    # pre-checked; default false
services = ["mdma-bandcamp"]                      # enabled only when it is chosen

[[user]]                                          # useradd -m -G <groups> -s <shell> <name>
name = "mdma"
groups = ["wheel", "audio", "video"]
shell = "/bin/bash"
```

- It parses into typed names (`PackageName`, `ServiceName`, `UserName`, `GroupName`, `LoginShell`, `RepositoryUrl`, `ProfileName` from the file name); an invalid one is refused at parse.
- Unknown fields are refused, never ignored: a profile written for a newer beacon fails loudly on an older one.
- No hostname (1044): the node's name is entered in the form. `welcome-to-<name>` is the beacon image's own name, a build parameter of the image (MDMA builds `welcome-to-mdma`), not part of a profile.
- Data partitions are a `[[partition]]` table (S3), described in §9.

### 3. A node has a list of profiles; the beacon merges them

The pure component `node_profile` parses and merges. Packages, services, users and repositories are joined; the result does not depend on the order. Refused, as typed errors, before anything is provisioned:

- zero profiles (986: refused before any disk is touched; the form is not even shown and the drives are not read);
- one profile name twice;
- a user the beacon creates itself (`admin`), passed to the merge as reserved;
- one user declared with other groups or another shell;
- a package required by one profile and optional in another;
- one optional package declared differently (pre-checked, or its services).

- a partition label of the beacon's OS partitions (`boot`, `root`, `var`), passed as reserved like `admin`;
- one partition label declared twice, or one mount (within a profile too);
- two partitions taking the rest of the disk.

### 4. The stages take the profile as input

- The provisioning form posts the chosen optional packages; the merged profile and the choice give a `NodeInstall`: packages, services, users, repository files. A choice the profiles do not offer is refused.
- `build_provisioning_plan` takes the `NodeInstall` as an argument (the seam of #57, like the hardware), and stage 5 gets it as its action's input, never as a global.
- Stage 5 keeps only the base system: the `admin` account (SSH keys, console password, wheel sudo), the Void base packages, the base services (`agetty-ttyAMA10`, `socklog-unix`, `sshd`, `dhcpcd`, `dbus`, `avahi-daemon`, and `wpa_supplicant` with wifi), networking, sshd, wifi and boot. It names no MDMA package, service, user, path or repository; a test reads its source to keep it so.

### 5. MDMA's profile equals the system of before

`mdma.toml` with the defaults installs exactly the former `TARGET_PACKAGES`, enables the former services, creates the `mdma` user as before and writes the same `/etc/xbps.d/10-mdma.conf`. Tests in memory compare them with the former constants, kept as literals. mdma-bandcamp is optional and pre-checked; mdma-usb, mdma-share and mdma-capture are optional and unchecked (they stay installable later from the console's Updates page, ADR-038 §6.2).

### 6. The beacon's self-update updates the profiles too

`beacon` depends on `mdma-node-profile` without a version, so updating `beacon` alone never pulls a newer profile onto an SD card. The beacon's self-update updates `beacon` and every installed package that owns a file in the profiles directory (`xbps-query -o '<dir>/*'`), so the beacon still names no profile package; its dry run notices a profile-only update. A failed query stops the update.

### 7. Packages fail loudly

What stage 5 did and checked now lives in INSTALL scripts. A step there that the beacon used to check exits nonzero with a message on stderr (`<package>: ...`), so xbps reports the install as failed: mdma-audio's WirePlumber drop-in link, and mdma-bandcamp's default `bandcamp.conf`.

### 8. The image checks it has a profile

`verify-packages.sh` fails when `beacon` depends on no package that ships `usr/share/beacon/profiles.d/*.toml`, and the SD image build fails when its platform rootfs has no profile.

### 9. Data partitions come from the profiles

```toml
[[partition]]
label = "metadata"            # GPT name and ext4 label: 1-16 of a-z, 0-9, '-', starting a-z
mount = "/metadata"           # one top-level directory, never a system one (/usr, /var, /boot, ...)
fixed_gb = 12                 # either a fixed size ...

[[partition]]
label = "music"
mount = "/music"
rest = { min_gb = 200 }       # ... or the rest of the disk, at least min_gb
```

- It parses into `DataPartition { label: PartitionLabel, mount: MountPath, size: DataSize }`, `DataSize = Fixed { gb } | Rest { min_gb }`; exactly one of `fixed_gb` and `rest`, and unknown fields are refused.
- A mount is never a system directory, `/home` included: a `nofail` data mount over it, missing or not, could hide `admin`'s SSH keys.
- `beacon` depends on `mdma-node-profile>=<its current version_revision>` (now `0.67.1_2`, the first with `[[partition]]`), so a beacon never runs with a profile older than its format; `verify-packages.sh` fails when that minimum is missing or stale.
- The beacon models a mount as `MountPoint = Os(Boot | Root | Var) | Data(DataPartition)`. The OS partitions (boot 512 MB, root 16 GB, var 8 GB, in this order) stay the beacon's own; the data partitions come only from the merged profiles, and stage 2 takes them as its action's input, like stage 5 takes the `NodeInstall`.
- Layout: the fixed partitions follow the OS partitions, in the order of the profiles (by name) and of their files; the rest partition comes last. With two drives it gets the whole secondary unless the primary is at least 1.5 times its size, as before.
- A profile installed later whose name sorts before the others and that declares a fixed partition puts it before their fixed partitions, so the planned order changes. An already provisioned node then no longer matches its plan and stage 2 refuses it with a layout mismatch (nothing is changed). That is safe, but such a node needs a wipe or a hand migration to take the new profile.
- Protection does not depend on the profiles (Joakim, Ludwig questions 1115 and 1135; ADR-007 §5, §8 and §11): every partition not named with an OS label (`boot`, `root`, `var`) is data, unnamed and non-GPT partitions and whole-disk signatures included. Data on another NVMe stops a run, `WipeAll` included, unless the user wipes that drive too on its own confirmation (bound to its fingerprint, re-checked before writing). Stage 3 never formats an OS partition whose filesystem label is not an OS label. The `WipeAll` confirmation names the data lost on each drive it repartitions. A test reads the source of the disk stages and their types: they name no data partition.
- `mdma.toml` declares exactly the partitions of before: `metadata` (12 GB, `/metadata`), then `music` (rest, at least 200 GB, `/music`). The partition-table, fstab and mount tests run on it with the expected tables of before.
- Kept as before, and open: `min_gb` is checked only on a single drive, where 0.67.1 checked its 200 GB; a two-drive node is not checked. The boot partition is not counted in the size of the rest partition, as before.

## Why

- The beacon becomes a generic provisioning tool; MDMA is one profile of it, home automation can be another, on the same node.
- Data, not code: a profile changes with its project's packages, released with them, and the beacon needs no release for it.
- Typed parsing and refused conflicts: a wrong profile stops the provisioning before a disk is touched, never half-provisions a node.

## Alternatives considered

- **Profiles compiled into the beacon:** every project change would be a beacon release, and the split (step b) would carry MDMA's list along.
- **Listing optional packages from the `mdma-plugin` tag in the repository index:** it needs the network before the form is shown, names an MDMA tag in the beacon, and cannot say that mdma-bandcamp is pre-checked.
- **A trait per project:** ruled out by the polylith rule (one interface, swapped components), and data suffices.

## Consequences

- `beacon` depends on `mdma-node-profile`. A beacon without a usable profile shows why and offers no form; a post is answered 503 with that page (and the drives-changed and layout refusals 409).
- The packaging contract gains `no_service=yes` for a package without a runit service.
- Each package owns what it needs on the node; a package not chosen leaves nothing behind (no `/music/downloads` without mdma-bandcamp).
- The MDMA-303 unit type and its layout (root, var, cache) are gone (986): the form offers MDMA-909 and MDMA-101.
- Later slice of #276: `welcome-to-<name>` as a build parameter of the beacon image.
