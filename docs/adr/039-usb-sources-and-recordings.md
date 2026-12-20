# ADR-039: USB sources and recordings

## Status

Proposed, 2026-11-30 (architect draft, revised the same day to Joakim's reframing from "own mixes" to USB sources and recordings). Points marked **Decided** are Joakim's; the rest are proposed.

- **Builds on:** ADR-038 (layers with their own logs; sources announce themselves), ADR-019 (USB stick sync: narrow mount API §8, playback must not suffer §9, guest sticks §11), ADR-033 (bin model), ADR-035 (service-owned facts, entity sorting), ADR-037 (verified lossless storage, crash order), ADR-012 (PcmHash), ADR-020 (source identity).
- **Amends:** ADR-038 §1.1, §2, §3.1, §3.2, §6.2, §6.5.2, §6.5.3, §6.5.7, §6.5.8; ADR-019 §1, §2, §4, §6, §8, §9, §11; ADR-026 §2 and §3 (each amendment is marked in its ADR).
- **Depends on:** ADR-038 §1–3 (named logs, layer writes, per-layer fold), none of it implemented yet. §13 orders that work into the slices.

- **Amended by ADR-065 (2026-12-14):** §10.1 recordings are not queued; §10.4 recordings write no plays, for now; §10.2 stands (gapless parts, implemented in mdma-audio).

## Context

- Joakim records DJ sets on a Tascam DR-40X. He wants them in MDMA: imported automatically, listened to, joined, binned, given metadata and cover art, played on the Pi, normalized and exported.
- **Reframing (Joakim, 2026-11-30):**
  - The material is *recordings*, which can be anything; a DJ set is one kind.
  - The service is the start of a general *USB source*. The user registers each device as what it is a source of:
    - recordings (the Tascam);
    - a player to sync music to and from (the car stick, ADR-019);
    - a temporary source to play from (ADR-019 §11);
    - a source to import from;
    - and so on.
  - Unknown devices are never acted on. They are only offered for registration.
- **Hardware, measured on stage2:**
  - In storage mode the recorder shows up as USB `058f:6335` (a generic Alcor reader), with USB serial `058F63356336` (the vendor and product ID plus "36", so generic too), exFAT, label `DR-40X`, and filesystem UUID `0123-4567`. That UUID is a constant the recorder writes when it formats a card, so every card it formats shares it.
  - Files are `MUSIC/YYMMDD_NNNN.wav`. NNNN is a global sequence that never resets; the date is the recording date.
  - The audio is 24-bit/96 kHz stereo PCM.
  - A recording is split at about 2,146,404,140 B (about 62 min). The continuation takes the next sequence number, with no suffix.
  - The card measured holds 66 WAVs (77 GB, 36 recordings) and reads at 20.4 MB/s through the import (measured 0.47.0; 21–22 MB/s raw, dd). A full first import took about 2 h; about 1 h 07 min idle is expected after 3b.4e (per part measured in 0.49.0: about 99 s idle, see the 2026-12-03 measurement amendment).
  - A power-only cable triggered PBTN shutdowns (#145). Prod ran on 900 mA PoE; since 2026-12-03 it runs on the official 27 W Raspberry Pi 5 USB-PD supply.
  - A continuation file is named with the date it was created, so a recording that crosses midnight continues under the next day's date.
- **Today:**
  - mdma-admin has no mount API, and mdma-usb does not exist.
  - ADR-038 §1–3 is not implemented.
  - `LayerName::{Library, Explore, Mixes}` and `SourceDescription::writes: LayerName` are on develop (pushed), but in no release.
  - mdma-audio resolves paths only through `get_track(hash).blob_path`, which covers owned tracks only.
  - NNG messages are capped at about 1 MiB and are JSON, so bytes cost up to 4× their size.
  - The gateway parses `SourceResponse` typed (ADR-038 §6.5.8).
- **Joakim's decisions:**
  - normalize is applied at playback and at export, and originals are never modified. The default is peak −1 dBFS (never lowering the level), set per node. The method (peak in dBFS, or loudness in LUFS with a true-peak ceiling) can be chosen at export and at playback;
  - CLI export honours `--format`;
  - import copies new takes automatically on plug-in, gated on #145;
  - clearing the card is a separate action the user confirms;
  - cover art is uploaded first; an SVG template renderer comes later;
  - recordings get their own console section, and everything can also be done from the CLI, with the complexity in the backend;
  - the bin matters;
  - a manual join keeps the absorbed recording as `JoinedInto` and can be undone by unjoin;
  - one shared Bin view lists playlists and recordings;
  - a device is identified by the marker file `/.mdma/device.json` written at registration, superseding ADR-019 §2's filesystem UUID identity (confirmed 2026-11-30);
  - guest sticks get session bindings and are forgotten after unplug; nothing is written to the medium, the registry or facts (confirmed 2026-11-30).

## Decision

### 1. mdma-usb: one source service, roles as components

1. **Package and service.** `mdma-usb` is one project and one optional xbps package (ADR-038 §6.2):
   - socket `/run/mdma/sources/usb.sock`, source name `usb`, source identity `mdma-usb` (ADR-020);
   - `depends` pins on `mdma-acid` and `mdma-library` at the version that ships ADR-038 §1;
   - INSTALL creates `/metadata/layers/recordings/` and `/metadata/usb/` (both owned by `mdma`), and `/music/recordings/`. REMOVE deletes none of them: recordings are permanent, and the registry is user data.
2. **What the service owns:**
   - Generic:
     - detection;
     - device identity;
     - the device registry;
     - the mount lifecycle and eject;
     - one job worker at `nice 19` with ionice idle, shared by every role, so an import and a sync never compete for the bus (ADR-019 §9).
   - Recordings role:
     - the take store and the render cache;
     - every write to the `recordings` layer.
3. **Polylith layout.**

   | Generic (any role) | Recordings role |
   |---|---|
   | `removable_media`: `/sys/block` diff, events | `recordings_protocol`: `RecordingsRequest`, `RecordingId`, `layout` |
   | `usb_protocol`: `DevicesRequest`, `DeviceId`, `DeviceFingerprint`, `Role`, `DeviceState` | `recorder_import`: recorder profiles, `group_chains`, import planner, card clear eligibility |
   | `device_registry`: registry model and store, marker read/write, pure `identify(registry, attached) -> DeviceState` | `recording_render`: decode, concatenate, gain, R128, encode (no USB code) |
   | admin mount API (`admin_ipc_protocol`) | `Gain` in `playback_primitives` |

   - The project composes them.
   - `Role` is a closed enum dispatched by `match` in the project; there is no `RoleHandler` trait. Roles differ in interface and behaviour; they are not build-time swaps of one interface.
4. **Optionality is per package.** Recordings is not its own package. If per-role installs are wanted later, that is a second project composing a subset of the role components: its Describe lacks that capability, and the two packages `conflicts` each other. It is never a second service sharing devices. The recordings domain components (`recordings_protocol`, `recording_render`, the store) contain no USB code. If recordings get a non-USB origin (browser upload, a network recorder), they move into a `mdma-recordings` project without a rewrite.
5. **mdma-usb is the only writer of the `recordings` layer today.** Writes go through the library with `layer: Recordings` (ADR-038 §5), under `mdma-usb`'s identity.
   - Edits (join, metadata, gain, bin) are `Recordings` requests to mdma-usb, which checks the invariants and writes the facts.
   - Without the service the layer is read-only: rows are shown and actions are disabled (ADR-038 §6.5.6).
6. **Reads.**
   - Recording reads never go to the service. Lists, details and play resolution come from the folded recordings log, through the library and replicas (ADR-038 §5).
   - Device reads do go to the service: device state is live and exists only on the node.

### 2. Devices: detection, identity, registration (generic)

1. **Detection.**
   - A pure diff of `/sys/block` snapshots gives `Inserted`, `Removed` and `MediumChanged`, and a 2 s poll loop runs it. No privilege and no libudev (as ADR-019 §6).
   - The snapshot also holds the udev facts of each medium's partitions (filesystem, UUID, label). A change in them (udev finishing its probe after the kernel showed the partition) is a `Probed` change: it re-identifies the medium, but it is not a medium change, so it never cancels an import.
   - A change triggers one `ListRemovable` call.
   - `medium_present` counts as insertion: the Alcor reader can appear with no medium.
2. **Identity is a marker on the medium. Decided** (2026-11-30; supersedes ADR-019 §2's filesystem UUID identity).
   - `DeviceId` is a UUID newtype in `usb_protocol`. It is written at registration to `/.mdma/device.json`: `{"version":1,"device_id":"<uuid>"}`.
   - Nothing else on the medium identifies it:
     - labels collide by design (`DR-40X`, `USB`);
     - the recorder writes the same filesystem UUID to every card it formats (`0123-4567`);
     - the USB serial is generic (`058F63356336`) and names the reader, not the medium.
   - `DeviceFingerprint { usb_id, usb_serial, fs, fs_uuid, label, size }` is for display and suggestions only, never identity.
   - ADR-019's manifest already lives in `/.mdma/`.
3. **Identify: one path for every inserted medium.**
   - mdma-usb mounts the medium read-only, reads the marker, looks it up in the registry, then unmounts unless a role action starts. Reading the marker is not acting: the mount is read-only and `noexec`, and nothing is copied.
   - The result is one `DeviceState`:
     - `Registered(Registration)`: the role's insertion action runs (§8.1, gated as in §3.4);
     - `Unregistered { marker: Option<DeviceId>, suggestion: Option<RoleSuggestion> }`: offered for registration only;
     - `Conflict { id }`: two attached media carry the same id, and neither is acted on;
     - `Unreadable { cause }`.
   - Built-in recorder profiles (DR-40X: label `DR-40X`, `MUSIC/YYMMDD_NNNN.wav`) produce only a suggestion.
4. **Registration** is a user action: the console Devices section, or `mdma usb register <device> --role recordings [--profile dr-40x] [--name <name>]`.
   - `<device>` is a kernel name or a label. A label must match exactly one attached unregistered medium (the ADR-019 §2 rule).
   - The sequence:
     1. Check the fingerprint is unchanged since listing.
     2. If the medium has no marker: mount `ReadWrite`, write the marker atomically (tmp, fsync, rename, fsync the directory), unmount.
     3. Write the registry.
     4. Run the role's insertion action.
   - A medium that already carries a marker is adopted: its id is kept and nothing is written. That covers a crash between steps 2 and 3, a second node, and a re-registration after `Forget`.
   - `Rebind { device, id }` binds a reformatted medium (marker gone) to an existing registration by writing that id back.
   - `Forget { id }` removes the registration and leaves the marker. MDMA writes nothing to unregistered media.
   - `MakeDistinct { device }` writes a fresh id to one of two `dd` clones. The volume serial is never rewritten.
   - Media that cannot be written (lock switch) cannot be registered; session bindings (§12) still work.
5. **The registry is settings, not facts.**
   - It lives in `/metadata/usb/registry.json` (`mdma:mdma 0700`), versioned and written atomically. mdma-usb is the only writer, and it is edited only through `Devices` requests.
   - `Registration { id: DeviceId, name, role: Role, registered_at, last_label }`.
   - `Role` is a closed enum: `Recordings { profile: RecorderProfile }` now; `PlayerSync { profile: SyncProfile }` and `ImportSource` later (§12). **Amended 2026-12-02 (slice 3b.3a):** the profile is `#[serde(default)]` to the DR-40X, so the `{"role":"recordings"}` that U2 wrote still parses; it is always written out (`{"role":"recordings","profile":"dr-40x"}`). `mdma usb register ... [--profile <name>]` defaults to the DR-40X; see the amendment at the end of this ADR.
   - Why not facts: a registration is one node's device configuration (ADR-019 §1). ADR-035 service facts attach to library subjects whose lifecycle the library owns. Devices have no library lifecycle, and replicas have no use for them.
   - What happened on a device is facts in the role's layer, keyed by `DeviceId` (§6.1).
6. **Claiming is the registry.** One service and one lookup: there are no per-service claim rules. The recorder profile never acts on its own.
7. **Clones** (ADR-019 §2, carried over to `DeviceId`):
   - inserted one at a time, two media with one id are the same device;
   - attached together, they are `Conflict`.

### 3. Mounting and power (generalises ADR-019 §8, §9)

1. **Admin API, built now with the recordings role as its first user:**
   - `AdminRequest::ListRemovable` answers `[RemovableDevice { device, usb_id, usb_serial, fs: Vfat | Exfat, uuid, label, size, medium_present, mounted: Option<MountState> }]`;
   - `Mount { device, mode: ReadOnly | ReadWrite }` answers `Mounted { path }`. It is idempotent for the same mode, and the mode changes only after an `Unmount`;
   - `Unmount { device }` flushes and unmounts.

   mdma-admin checks every device itself (USB bus in sysfs, vfat or exfat, medium present). **Amended 2026-12-07 (ADR-048):** `MountForImport { device }` is a fourth request; for it alone the filesystems widen to NTFS (`ntfs3`) and HFS+ (`hfsplus`), read-only. These requests are reachable on the local admin socket only: the gateway refuses them.
2. **The mount point is `/run/mdma-usb/<kernel device>`** (for example `sda1`), mounted `nosuid,nodev,noexec` and readable by group `mdma`. It is not keyed by UUID: two DR-40X cards attached at once share one. **Amended 2026-12-01 (slice 1b):** the root was `/run/mdma/usb`, but `/run/mdma` is owned by `mdma`, which could swap `/run/mdma/usb/<name>` for a symlink and steer a root mount over `/etc`. The root is now `/run/mdma-usb`, root-owned directly under root-owned `/run`; see the amendment at the end of this ADR.
3. **Read-only by default.** `ReadWrite` is used only for:
   - the registration marker (§2.4);
   - the recordings card clear (§8.4);
   - later, stick sync writes (ADR-019 §4).

   Each sequence unmounts when it ends. **Amended 2026-12-02 (slice 3b.3a):** reads are mount leases, below.
4. **Power (#145).** Auto-import makes plugging in the normal interaction, so automatic import is gated on two things:
   - #145's root cause being understood;
   - a measured plug-in and import run on the prod power setup (900 mA PoE), with the kernel log checked for undervoltage.

   Until then, import starts on a CLI or console trigger. **Decided:** auto-copy on plug-in, gated on #145.

### 4. Describe and layers

1. **The layer is `recordings`.** `LayerName::Mixes` becomes `LayerName::Recordings`, wire `"recordings"`, log `/metadata/layers/recordings/facts.jsonl`. It is `Permanent`.
   - Rename it now (slice P0). It is on the pushed develop but in no release; no node has the directory and nothing writes it.
   - The name says what the material is (own recordings, not owned commercial music), not which device produced it.
2. **`SourceDescription::writes` becomes `BTreeSet<LayerName>`** (a JSON array, which may be empty):
   - mdma-bandcamp writes `{library}`;
   - mdma-ytdlp writes `{explore}`;
   - mdma-usb writes `{recordings}`, plus `library` once the import role ships (its ingests carry `mdma-usb` as the writer).

   `GET /api/layers` joins a layer to every described source whose `writes` contains it. This is also unreleased, so it changes with P0.
3. **Capabilities.**
   - `Devices` covers `SourceRequest::Devices(usb_protocol::DevicesRequest)`: `ListDevices`, `Register`, `Rebind`, `Forget`, `MakeDistinct`, `Eject`, `GetDeviceStatus`. *(`Eject` is implemented, ahead of U2, in ADR-048 slice I3: see ADR-048 "Eject".)*
   - `Recordings` covers `SourceRequest::Recordings(recordings_protocol::RecordingsRequest)`.
   - Later roles add `PlayerSync`, `GuestPlay` and `Import`.
   - Describe is static: it states which roles the build contains, not which devices are bound.
4. **Clients address capabilities, not source names** (ADR-038 §6.5.5). The CLI and the console pick the source whose Describe has `Recordings`.

### 5. Recordings role: storage

1. **Takes are stored as verified FLAC** (ADR-037 precedent).
   - `lossless_encoder` is generalised from AIFF to WAV, keeping one acceptance rule:
     - `flac -8 --keep-foreign-metadata --verify`;
     - PcmHash(WAV) equals PcmHash(FLAC);
     - `flac -d --keep-foreign-metadata` rebuilds the WAV byte for byte.
   - A WAV that fails is stored unchanged as a WAV take. That is safe, because a DR-40X file is always under 4 GB.
   - `bext`, `iXML` and any other RIFF chunk survive inside the FLAC.
2. **Content-addressed store:**
   - `/music/recordings/takes/<hex>.flac` (or `.wav`);
   - `/music/recordings/staging/`;
   - `/music/recordings/cache/`.

   It sits outside `/music/blobs` and `/music/inbox`, so no library sweep sees it. `recordings_facts::layout::TakeLayout` is the one definition of these paths (**amended 2026-12-02**: it was to live in `recordings_protocol`; see the slice 3b.1b amendment). `recordings_protocol::layout` in §1.3 and §9.1 reads the same.
3. **Crash order** (as ADR-037 §7):
   1. copy from the medium to staging, hashing on the fly;
   2. encode and verify;
   3. rename into `takes/`;
   4. write the facts;
   5. remove the staged WAV.

   A startup sweep cleans up staging and never promotes a leftover.
4. **Renders are derived.**
   - Export renders and listen proxies are written to `cache/<render-key>.<ext>`. The render key is the hash of (ordered take hashes, computed `Gain`, format and parameters). Two normalize choices that give the same gain share a render.
   - They are never facts. There is no size cap, because the node has 2 TB.
   - Eviction:
     - an export render is deleted a set time after its last download (proposed: 7 days);
     - a listen proxy is deleted when a new key supersedes it;
     - a render whose parts changed is never served again and is deleted by the same sweep.
   - A render is refused with a typed error when free space would drop below the §5.5 margin.
5. **Space.** Before an import, check free space for the planned takes (WAV size × 0.75) plus one staged WAV, with a margin. If there isn't enough, the import is refused with a typed error; it is never partly run. **Amended 2026-12-02 (slice 3b.4e):** with the overlap the bound is Σ copies × 3/4 + 4 × the largest file + 1 GiB; see the 3b.4e amendment.

6. **Staging trust model (2026-12-02, slice 3b.4c).** Staging is never synced and never trusted. The hashes taken while a file is read from the card (SHA-256 and PcmHash, in the one copy pass) are the only trust anchor. A FLAC take is proven against them by ADR-037 check 5.3 (the rebuilt WAV hashes to the stage hash). A WAV kept as it is is re-hashed against the stage hash, then synced, before it is promoted; a mismatch is a copy mismatch and no take is made. When the streaming PcmHash cannot take a WAV (for instance `data` before `fmt `), its PcmHash is read from the staged file instead; a FLAC is still proven by 5.2 and 5.3 and a kept WAV by the re-hash.
7. **Background work yields to playback (2026-12-02, slice 3b.4d; ADR-037).** The encoder is told by a `CpuBudget` how much of the machine it may take: `Quiet` (`flac -j1`; the checks and the source hashes run in turn) or `Full { threads }` (`flac -jN`, N = cores − 1, at least 1; the checks and hashes run in parallel). The budget is asked per take, at exactly two points: before `flac` encodes (its `-j`; `flac` cannot change it while running) and when the checks start (in turn or in parallel). `mdma-usb` answers from the playback service (`GetTransport` on every deck): any deck playing, a preview included, is `Quiet`; paused counts as idle (`Full`); an unreachable playback service, a timeout or an error reply counts as playing (`Quiet`). The encoder's own default is `Quiet`, as the library's conversions also run while music may play. `-jN` needs flac 1.5, so `mdma-usb` and `mdma-library` depend on `flac>=1.5`. The probe asks over one connection (500 ms timeout), replaced after a failure (`ReqSlot`, #165), because NNG's dialer can stop for good when playback restarts; and it never dials and drops, because a dial dropped mid-handshake can stop an nng 1.4 listener for good (#168). nice 19 stays, but alone it does not protect playback (memory bandwidth, cache, heat).

   **Amended 2026-12-02 (slice 3b.4e): the budget governs only the finishing stage.** The copy pipeline (the reader thread and the hasher/writer; 3b.4e amendment, item 4) does not depend on it: hashing is the trust anchor and must happen in the copy pass, and deferring it under `Quiet` would cost a second full read of the card. `Quiet` is therefore one finishing thread plus the copy pipeline, about 1.3 cores, which is within cores − 1 (never more than two runnable threads). The reader is blocked on the card and the copy writes at card speed, so its memory bandwidth is negligible. The budget is logged for each run's first decision and for every change: info for idle and playing, warn when unreachable (for example `playback idle: import at full (flac -j3, checks in parallel)`). A run's budget is fresh, so each run's first decision is logged even when it equals the last run's.

### 6. Recordings role: identity

1. **A take** is one stored file, and its entity is its `ContentHash`. Its facts are:
   - `EncodedFrom` (the WAV's hash) and `PcmHash`;
   - `RecordedAt`, from `bext` if present, otherwise from the file-name date plus the mtime minus the duration;
   - `OriginalName` and `SourceDevice(DeviceId)`;
   - the stream properties and the duration;
   - the import record: size, mtime, and the SHA-256 of the first and last MiB.

   **Amended 2026-12-02 (slice 3b.1b): these are `recordings.*` service facts, not `MusicValue` variants.** A variant would put recording vocabulary in the owned track fold (ADR-038 §4). Typed values with `encode`/`decode` live in `recordings_facts`; the library stores them as opaque `ServiceValue`s. `RecordedAt` is not an instant: `recordings.recorded` holds a naive reading of the recorder's clock (`At(RecorderTime)`, or `Date(NaiveDate)` when the first part was edited), and the device is in `recordings.origin` and the import records. The instant is computed at the edge, later: a per-device clock correction, then `RecorderTime::to_instant(zone)`. The keys:

   | Subject | Key | Value | Semantics |
   |---|---|---|---|
   | take | `recordings.take` | `TakeInfo` | latest wins |
   | take | `recordings.imported` | `ImportRecord` | set: an assert adds, a retract of an equal value removes |
   | recording | `recordings.parts` | `[ContentHash]` in chain order | latest wins |
   | recording | `recordings.origin` | `RecordingOrigin` | latest wins, written once |
   | recording | `recordings.recorded` | `RecordedReading` | latest wins |
   | recording | `recordings.title`, `.artist`, `.genre` | text (trimmed, non-empty, at most 200, 200 and 100 characters, no control characters) | latest wins |
   | recording | `recordings.description` | text, as above but at most 5000 characters and it may run over lines | latest wins |
   | recording | `recordings.date` | `YYYY-MM-DD`, the canonical form only | latest wins; when absent the date is the day of `recordings.recorded` |
   | recording | `recordings.cover` | the `sha256:` hash of the image (a `CanonicalHash`) | latest wins |

   **Amended 2026-12-03 (slice E4): recording metadata.** The six keys above are written by `RecordingsRequest::SetMetadata { id, fields }`, answered by mdma-usb's service (not by the import supervisor) as `MetadataSet` or `MetadataRefused`, as one batch of `WriteSubjectFacts`. The facts are written as the user's source (`mdma`, origin `User`), not as the importer's, so an edit is told from what an import wrote and a person's edit can be retracted from any UI. A value that does not fit its type is unreadable to the fold (counted in `unreadable`), never half-valid. A `cover` fact is refused (`CoverNotFound`) unless an image of that hash is held under `covers/` (§9.1). An older node cannot parse the request and refuses it as unsupported. Clearing a field is not part of this slice.
2. **A recording** is a `RecordingId` (UUID) with the entity `recording:<uuid>`. It is the subject of every user-facing fact:
   - `RecordingParts([ContentHash])`: the ordered takes, latest wins;
   - title, artist, date, cover (the `ContentHash` of an image in the take store), tracklist (R6+);
   - `Measurements { parts_key, sample_peak_dbfs, true_peak_dbtp, integrated_lufs }`, measured over the concatenated parts. `parts_key` is the hash of the parts list, so measurements taken before a join or unjoin are recognisably stale, and the analysis job re-runs;
   - bin state.

   No gain is stored (§7.3). A DJ mix is a recording with a tracklist; there is no separate type and no kind enum until a feature needs one.

3. **A join writes no bytes. Decided:** the absorbed recording is kept as `JoinedInto` and can be undone by unjoin. Joining B into A is one commit:
   - `RecordingParts(A) := A ++ B`;
   - `JoinedInto(B) := A`.

   A keeps its id and metadata. B's metadata stays on B and comes back with an unjoin. A field missing on A is filled from B only on request. Playback and renders treat the parts as one sample-continuous stream.

   An unjoin restores `RecordingParts(A)` without B's takes and retracts `JoinedInto(B)`. Both recordings' measurements become stale and are re-measured.
4. **Split chains are grouped at import.** Takes that the pure `group_chains(&RecorderProfile, &[CardFile]) -> Vec<Chain>` recognises become one recording with N parts. The rules:
   - a part is at the profile's split size;
   - the next sequence number follows;
   - the stream format is equal;
   - the mtime does not contradict a split (amended 2026-12-01: an overlap veto, not a tolerance; see the amendment at the end of this ADR);
   - the date is the same, or the next day's. **Measured:** the DR-40X names a continuation with its creation date, so a part started after midnight carries the next date. A gap of more than one day is never a chain.

   If `bext` `TimeReference` is present, it is used for exact continuity. The grouping is property-tested. A manual join covers the cases it misses.
5. **Entity sorting** follows ADR-035 §4.1 within the recordings log: `recording:` lines are recording facts and `sha256:` lines are take facts. A take never becomes an owned track (ADR-038 §3.1).
6. **A layered write names a typed subject (amendment, 2026-12-01, found in slice 2).** The library's layered requests (`WriteFact`, `RetractFact`, `GetFacts`) are keyed by `ContentHash` today, which fits owned tracks and takes. A recording is not a `ContentHash`, and its `recording:<uuid>` entity is never smuggled through one.
   - The subject of a layered write is a typed value: `ContentHash` for an owned track or a take, `RecordingId` for a recording. The request that writes recording facts takes a `RecordingId`, and its entity string is made in one place from the type.
   - `RecordingId` is a parsed type (a UUID) in a primitives crate (with `ContentHash`'s siblings), not in the `recordings_protocol` role crate. `library_projection` (the recordings fold) and the library's request both need it, and neither may depend on a role crate.
   - The shape of that request (a `subject` enum on the existing requests, or a recordings-only request) is decided with slice 3b, which implements it. Slice 2 changes nothing here: its layered requests accept `ContentHash` keys only.
   - **Decided 2026-12-02 (slice 3b.1b): a new additive request, `WriteSubjectFacts`.** `WriteFact`, `RetractFact` and `GetFacts` are unchanged. See the amendment at the end of this ADR.

### 7. Audio processing

1. **`recording_render`** is pure Rust except for the encoder. **Amended 2026-12-03 (slice E6a):**
   - decode is `audio_hash::decode_flac`, the claxon path that checks each part's frames, its FLAC MD5 and the PcmHash the take store recorded for it; it is not `audio_decoder`;
   - sample-exact concatenation across parts;
   - the gain stage (§7.2) and the peak analysis pass (§7.3);
   - output is a **FLAC master only**, written by the `flac` CLI fed raw PCM on stdin. `recording_render` writes no WAV, no RF64 and no lossy file, and its EBU R128 loudness and true-peak analysis (`ebur128`) is not built (`Normalize::Loudness` stays open, §7.3).
   - **Every other format, and all shaping (rate, depth, MP3, tags, cover), goes through `audio_transcoder` (ffmpeg),** which gained the quality, MP3 and cover support the export needs (slice E1). It is the one place that resamples (soxr) and the one place that dithers a depth reduction.
2. **Gain** is a `Gain` newtype in dB, in `playback_primitives`, next to `Volume`.
   - It is computed by one function, `normalize_gain(&Measurements, Normalize) -> Gain`, which the engine path (mdma-audio) and `recording_render` share.
   - `Gain::linear()` is the one conversion to a factor.
   - **Amended 2026-12-03:** the gain stage requantizes to the **master's depth** with seeded TPDF dither (the difference of two uniform draws, ±1 LSB) whenever the gain is not exactly 0 dB; at 0 dB the samples pass bit-exact. The seed is the master key's, so the same key gives the same bytes on every machine (the generator is SplitMix64, written in the crate, not borrowed). Every output is within **less than 1.5 LSB** of `sample × gain` (0.5 from rounding, under 1 from dither); it is not "within 1 LSB". The dither of a later reduction of the export's depth (24 to 16 bits) is not this one: it belongs to `audio_transcoder`, as the only depth-reduction dither in the system (§7.1).
3. **Normalize. Decided:** applied at playback and at export, with the method selectable at both, and a per-node default of peak −1 dBFS.
   - `Normalize::{None, Peak { target: Dbfs }, Loudness { target: Lufs, ceiling: Dbtp }}`, with validated newtypes.
     - `None` gives 0 dB, for bit-exact lossless export. (Proposed; Joakim named only peak and loudness.)
     - `Peak` gives `max(0 dB, target − sample_peak)`.
     - `Loudness` gives `min(target − integrated, ceiling − true_peak)`, so it never clips. Proposed defaults when loudness is chosen without values: −14 LUFS, −1 dBTP ceiling.
   - **Amended 2026-12-03: peak normalization never lowers the level, and the default is −1 dBFS.** Peak normalization only raises the level until the peak reaches the target. A recording whose peak is already at or above the target is left exactly as recorded: unity gain, which is bit-exact with no dither. Reason: the first real export of Joakim's mix (peak about −1.25 dBFS) had −1.75 dB applied under the old −3 dBFS default, and he never wants a recording made quieter. `normalize_gain` stays the one gain function. The headroom reasoning of the amendment below (−3 dBFS covers inter-sample overs of a resample) no longer sets the default: a hot recording keeps its level, and the transcoder's own handling covers overs. Loudness is not built yet; under this rule a future loudness mode must not attenuate either, unless Joakim explicitly decides otherwise.
   - Analysis writes only measurements (§6.2). No gain is stored, so changing a method or a default never rewrites facts.
   - **Amended 2026-12-03 (slice E6a): headroom and the measurement fact.**
     - A peak target is at most −0.1 dBFS (`Dbfs`), and the default was −3 dBFS (now −1 dBFS, see above). That headroom also covered the inter-sample overs that a resample to a lower rate can make, which a sample-peak target does not see.
     - The measurement is the fact **`recordings.measurements`** about a recording: `{ sample_peak, parts_key }`, latest wins. `sample_peak` is the largest absolute sample as a fraction of full scale (finite, not negative, checked when read). `parts_key` is a canonical SHA-256 of the ordered content hashes of the parts (`PartsKey`, in `recordings_facts`).
     - It is a fold like the metadata facts: the codec is in `recordings_facts`, the fold in `library_projection::recordings`, and `RecordingInfo::measurements` carries it. The fold does not judge staleness. The render job does: a measurement whose `parts_key` is not the recording's current key (a join, an unjoin, a part replaced) describes other audio and is taken again.
     - The render job takes it once per set of parts and reuses it for every later export, whatever the format or the target. It takes none for `Normalize::None`, which needs no peak.
     - It is written under mdma-usb's own fact source (`Import`), through `RecordingsLibrary::write`, and not as the user's (`write_user_edit`): it is derived from the audio and no person's edit, and a person's edit must stay distinguishable from what the node worked out.
     - Follow-up, not built: take each part's sample peak at import, in the PcmHash pass, so that a recording's peak is the largest of its parts and a first export needs no extra decode.
   - **Node default.**
     - It lives in `/metadata/settings/normalize.json` (`mdma:mdma 0640`, written atomically).
     - mdma-usb is its only writer, through its `Config` capability (`normalize_method`, `normalize_target`, `normalize_ceiling`).
     - mdma-usb and mdma-audio read it, so playback resolves it while mdma-usb is down.
     - An absent file means the built-in default `Peak { target: −1 dBFS }`. That is the normal state before anyone sets it, not a failure.
   - **Choice per use.**
     - Export: `--normalize none|peak[:<dBFS>]|lufs[:<LUFS>[:<dBTP>]]`, defaulting to the node default. **Amended 2026-12-03:** `StartRender` carries a resolved `Normalize`, not an option: the node does not resolve a default on a request. The node default file (above) is not built and no request lets a client read it, so for now every client (the CLI, the console export dialog) sends `Normalize::default()` (peak −1 dBFS) when the user gave no method. When the node default can be read, the client resolves it and still sends a `Normalize`.
     - Playback: a playback setting, `PlaybackNormalize::{NodeDefault, Explicit(Normalize)}`, held by playback and passed to mdma-audio with each preload.
4. **Verification.**
   - Takes: the §5.1 acceptance.
   - Lossless renders: the PcmHash of the PCM fed to the encoder must equal the PcmHash of the written file.
   - A render with `Normalize::None` (0 dB) proves the concatenation is lossless with respect to the takes.

### 8. Recordings lifecycle

1. **Detect (R1).** When a medium registered as `Recordings` is inserted, mdma-usb lists it with the registration's profile, groups chains, and marks each file new or known. A file is known when (`DeviceId`, name, size, mtime) matches a take's import record. It then emits `RecordingsEvent::DeviceReady { device, pending }`.
2. **Import (R2).**
   - It copies new takes only, oldest sequence first, one file at a time. It can be paused and resumed, and it continues where it stopped after an unplug.
   - A take whose WAV hash is already some take's `EncodedFrom` is discarded after hashing.
   - Progress is reported through events and `GetImportStatus`.
3. **Unmount.** When the import ends, the medium is unmounted and the console shows "safe to remove". **Amended 2026-12-02 (slice 3b.4e):** the medium is unmounted once the last file is copied, before the import ends; the remaining takes are finished from staging.
4. **Clear card (R4).** **Decided:** a separate request, confirmed by the user, never automatic. A file is eligible only when all of these hold:
   - it is a WAV in the profile's directory;
   - its (`DeviceId`, name, size, mtime) matches an imported take;
   - the take's blob exists and passed verification;
   - its first and last MiB still match the import record.

   The sequence: remount `ReadWrite`, unlink eligible files only, flush, unmount. It never formats and never touches other files, including `/.mdma/`. The answer lists what was cleared and what was skipped, with reasons.

### 9. Large bytes bypass NNG

1. **No audio bytes travel over NNG.** The console is the node's HTTP byte server:
   - `GET /api/recordings/{id}/listen` serves the proxy;
   - `GET /api/recordings/{id}/parts/{n}` serves an original take;
   - `GET /api/recordings/{id}/renders/{key}` serves a finished render.

   All three support `Range`, with `Content-Length` and `ETag` set to the content or render key. Files are opened read-only, from paths that come only from `recordings_protocol::layout`. The console also hosts uploads (cover art), and the request carries only the stored hash.

   **Amended 2026-12-03 (slice E4): the cover upload.** `PUT /api/recordings/covers` takes the image as the body. It accepts a JPEG or PNG by its first bytes (415 otherwise) of at most 20 MB (413 otherwise), and writes it to `<recordings>/covers/<sha256>.<jpg|png>` by a temporary file in the same directory and a rename, so the same bytes land on the same file and are not written again (`201` when written, `200` when held). The answer is `{hash, kind, created}`; the client then states the hash as the `recordings.cover` fact. The path is `TakeLayout::cover` (`recordings_facts`); `covers/` is apart from the library's `cover-art/`, which the library heals and prunes. The console and mdma-usb both run as `mdma`, so the files are readable without a shared group; the mdma-usb package creates the directory and the console makes it when missing.
2. **Browser listening** uses one CBR MP3 proxy per recording, covering all parts in one file:
   - seeking is native, by byte range, and there is no gap at part boundaries;
   - gain is the node default's (§7.3), because browser listening is playback. Proxies are not rendered per method: comparing methods is not what the proxy is for, and one proxy per method multiplies the renders;
   - the key holds the computed gain, so a change of node default, a join or an unjoin gives a new key;
   - it is rendered as a cached job after import, join, unjoin or a change of default. Until it exists, the route answers 409 with the job status.
3. **Downloads.**
   - Takes are served as stored.
   - Exports are render jobs, downloaded when done, so a multi-GB download has a length and can be resumed. **Amended 2026-12-03 (slice E6a):** the request is `StartRender { recording, format: ExportFormat, normalize: Normalize }`, with `GetRenderStatus` and `StopRender` beside it (a separate status type, not a kind of `ImportStatus`: an import is about a card and its takes, a render about frames and a file). There is no `split`. The default `Normalize` is the node default's, resolved by the caller before the request.
   - **The job is a two-stage cached job in mdma-usb**, which the console only serves from: a FLAC master `cache/<recording uuid>.master.<master key>.flac` (the parts joined with the gain, §7), then the export `cache/<recording uuid>.<export key>.<extension>` made from it by `audio_transcoder`, with the tags and cover of the recording's metadata (§6, E4) written into it. The keys are canonical SHA-256 digests (never `derive(Hash)`):
     - the **master key** is the parts key, the gain in dB (as the bits of the `f64`) and the renderer's version;
     - the **export key** is the master key, the transcoder's `key_token` for the format (the container and the resolved rate, depth or bit rate, so that two formats that make the same output share a key), the title, artist, genre, date (the recorder's day when none is stated), description and cover hash, and the transcoder's output version.
     - A request that finds its export ends at once; one that finds only the master transcodes; the measurement and the master are made only when missing. The export is **always** transcoded, even when the master already is the format asked for: `is_export_ready` looks at the audio alone, and the tags and the cover only get in by a transcode.
     - Files appear under a key only whole (written beside it under a hidden temporary name and renamed); a killed run's leftovers are swept when the next job starts. One export is kept per recording: the one an export supersedes is deleted. One master is kept per recording too: when a master is made or found for a recording, that recording's older masters are deleted (an export made from one is a file of its own and stays), which also fixes #172 (masters were never collected). The master's key is unchanged; only its file name carries the recording's uuid, so a master under the old name `cache/<master key>.flac` is a cache miss and is made again once. The recording's id is in the export's name so that the job finds its files without a record of its own.
     - **One background job at a time:** a render is refused while an import runs (`RenderError::ImportRunning`) and an import while a render runs (`ImportError::RenderRunning`), by one slot the two supervisors share. The render thread runs at nice 19 and the idle I/O class, like the import's; the `flac` and the ffmpeg it starts run so too (the `flac` inherits it from its thread, ffmpeg is also asked for it), with their threads from the CPU budget that playback decides. A `StopRender` ends it between blocks and kills the child, and leaves nothing under a key.
     - The status carries the phase (preparing, measuring, mastering, transcoding), the frames done out of the recording's frames, and at the end the key, the file name, the size, the gain, the number of samples the gain stage clamped (which a normalizing gain never makes: a non-zero count is logged) and whether the file was found. A failure is a typed `RenderError` (a cover the format cannot carry, a size a WAV cannot hold, a part that cannot be rendered from, a library or machine failure).
     - The route `GET /api/recordings/{id}/renders/{key}` serves the export with `Range`, `ETag` = the key, `If-Range`, and 409 while the job is unfinished.
4. **CLI.** `mdma recordings export --format <f> [--normalize <method>]` asks the `Recordings` source for the render over the gateway. It then downloads from the node's console route, resuming if interrupted, and verifies the ETag.
5. **Formats, quality and the 4 GB limit** (**Decided**: `--format`, honoured literally). **Amended 2026-12-03:**
   - `--format` is `flac` (the default), `wav`, `aiff` or `mp3`. **There is no `rf64`:** `wav` and `aiff` have 32-bit size fields, and the way past them is `flac`, not a format the players and the transcoder do not share.
   - The quality flags are `--rate keep|44100|48000|88200|96000`, `--depth keep|16|24` and, for `mp3`, `--bitrate 128|192|256|320`. They parse together into one `ExportFormat`. `--bitrate` without `mp3`, `--depth` with `mp3` and a `--rate` above 48 kHz with `mp3` are each a parse error. A rate is a limit (a source at or below it is kept), a depth a ceiling: never an upsample and never a widening.
   - The defaults are constants in `audio_transcoder`, which the CLI and the console read: **`PcmQuality::SHARE` for recordings** (at most 48 kHz and 24 bits: what SoundCloud takes, and what a share wants) and `PcmQuality::CDJ` for tracks (at most 48 kHz, the depth kept); the MP3 default is 320 kbps CBR.
   - The output size is known before rendering, from the resolved shape. `wav` or `aiff` over 4 GiB is refused before any work, with `TooLarge` naming the size, and the CLI warns when the predicted file is over 4 GB (SoundCloud's limit). A `wav` with a cover is refused before any work too (`CoverUnsupported`): a WAV cannot carry one, and the cover is never dropped silently.
   - `--split <part|duration>` is not built.

### 10. Playback on the Pi

1. Playback queues `PlayRef::{Owned(CanonicalHash), Recording(RecordingId)}` (the ADR-026 amendment). Explore and session devices (§12) add variants later.
2. **mdma-audio resolves a `PlayRef` into `[PlayPart { path, gain }]`:**
   - `Owned` goes through `get_track` as today, with gain 0;
   - `Recording` goes through the library's layered `ResolveRecording(RecordingId)`, which answers the parts' stored paths and the `Measurements` from the recordings fold, so it works while mdma-usb is down. mdma-audio computes the gain with `normalize_gain` from the preload's `PlaybackNormalize`. `NodeDefault` is read from `/metadata/settings/normalize.json` (§7.3).
   - If the measurements are missing or stale, gain is 0 dB and the console shows "not yet analysed". The ADR does not guess a gain.

   Parts are preloaded back to back, so playback is gapless.
3. **The engine applies gain per item:** `preload_track(path, gain)`, before the master `Volume`. Output is bit-perfect only at 0 dB (`Normalize::None`, or a measurement that already meets or exceeds the target).
4. **Play facts follow the layer.** A play of a recording is written to the recordings log, never the owned log (ADR-038 §4).

### 11. Bin

1. **The model is ADR-033's:** delete bins at once with an Undo toast; Restore; Purge and Empty confirm. **Decided:** the bin matters.
2. **Storage is facts, not file location.**
   - `Binned` and `Restored` are written on `recording:<uuid>`, latest wins. The fold hides binned recordings from lists.
   - Purge writes `Purged`, deletes cached renders, and deletes take blobs that no non-purged recording references.
   - The log is never rewritten.
3. **Decided: one shared Bin view** lists binned playlists and binned recordings, with a kind badge. There are two backends.
4. Card clear and bin are unrelated.

### 12. Other roles (planned shape, not in the first slice)

1. **PlayerSync** (ADR-019): the stick profile becomes the role's configuration in the registry, and the sync state stays in the stick's manifest. It writes no facts.
2. **ImportSource:** new audio on a registered medium is offered, or later auto-copied, to `/music/inbox/usb/<device-id>/` (ADR-019 §7). The ingest names `mdma-usb` as the writer, so `writes` gains `library`. **Amended 2026-12-07 (ADR-048):** a registered import keeps `<device-id>`; a one-off session import (§12.3), which has no id, uses a sanitized `<name>` (ADR-048 §4).
3. **Session bindings. Decided** (2026-11-30): guest sticks are forgotten after unplug. Session bindings cover temporary use without registration: guest play (ADR-019 §11) and import once.
   - `Binding::{Registered(Registration), Session(SessionRole)}`. `SessionRole` holds only read-only roles, so a session binding cannot write by construction.
   - It lasts one insertion and is held in memory. Nothing goes to the medium, the registry or facts.
   - A guest medium's listing is served live by mdma-usb. That is an exception to ADR-038 §5, justified because the content exists only while it is inserted.
   - Its playback variant and whether its plays are recorded are decided with that role.

See ADR-048: the one-off session import of a drive (and the NTFS and HFS+ read-only mounts it needs) is the first use of the session binding above.

### 13. Order of work

- **P0:** `LayerName::Mixes` → `Recordings`; `writes: BTreeSet<LayerName>`. Gateway, console, bandcamp and CLI change together (unreleased).
- **G0:** the gateway relays source traffic raw (§14).
- **L1:** ADR-038 §1 (`LogName`, per-log locks and epochs) and §5 (library writes with `layer`).
- **U1:** `removable_media`, the admin mount API, `ListDevices` with identify (no registry yet, so every device is `Unregistered`). It runs in parallel with L1 and G0.
- **R1:** recorder profile, listing and `group_chains` over an attached device (pure, read-only), shown as suggestion detail. In parallel.
- **U2:** registration: marker, registry, `Register`, `Rebind`, `Forget`, `MakeDistinct`, `Eject`, the console Devices section and `mdma usb …`. First measure that the DR-40X tolerates `/.mdma/` (open question 1).
- **R2:** import, writing take and recording facts from the first day. Needs L1, U2 and R1. Auto-start is gated on #145 (§3.4).
- **L2:** the recordings fold, `ResolveRecording`, `CatalogRow::Recording`, replicas.
- **R3:** listening (proxy) and download. Needs L2.
- **R4:** bin and card clear.
- **R5:** join.
- **R6–R10:** metadata, cover upload, Pi playback (§10, with `PlaybackNormalize`), normalize (§7.3: measurements, `normalize_gain`, the node default file and the `Config` fields), export (§9.5, `--format` and `--normalize`).
- **Later roles:** PlayerSync (ADR-019 phases on top of U1/U2), ImportSource, session bindings.

Persisted recordings state is facts, never files-as-state: a sidecar or a private JSON would be a second state model and a migration, the problem ADR-035 removed. The registry (§2.5) is configuration, not recordings state.

### 14. The gateway relays source traffic raw

Before `RecordingsRequest` grows:
- the gateway parses only the routing envelope (the source name) and forwards request and reply bytes unchanged;
- `SourceNotInstalled` and transport failures stay gateway answers;
- clients parse replies.

New source request types then need no gateway deploy, and `Capability::Unknown` stops losing information.

## Amendment, 2026-12-01 (slice 1b: found in review and measured on a real card)

1. **The mount root is root-owned (replaces §3.2's path).** Mounts go under `/run/mdma-usb/<kernel device>`, a directory owned by root and not writable by anyone else, directly under root-owned `/run`. Nothing under `/run/mdma` is used: that directory is `mdma`-owned, so `mdma` could replace a mount point in it with a symlink and get a root mount over any directory.
   - On every `Mount` mdma-admin looks at the root with `symlink_metadata`: a real directory, owned by root, `mode & 0o022 == 0`. A missing root is created (one `mkdir`, never `create_dir_all`) with mode 0755.
   - The mount point is made with a plain `mkdir` and looked at again: a real directory (not a symlink), owned by root. Anything else is refused.
   - `Unmount` uses `umount2(target, UMOUNT_NOFOLLOW)`.
   - The admin service also refuses: a medium whose `diskseq` changed while the mount ran (it is unmounted again), a device with anything stacked on it (`holders/`), and a device whose disk has a part mounted outside the mount root.
   - Mounts are `ro,nosuid,nodev,noexec`, `fmask=0337`, `dmask=0227`, `time_offset=0`, with `iocharset=utf8` (exFAT) or `utf8` (FAT).
   - **Residual attack surface:** auto-mounting a stranger's stick hands its filesystem to the kernel's exFAT/FAT driver. `ro,nosuid,nodev,noexec` stops the medium acting through the mount, but not a bug in the parser, which is why only vfat and exfat are mounted, only read-only, and only after the checks above. A parser bug in those drivers is the exposure that remains, and it is accepted. **Amended 2026-12-07 (ADR-048):** an explicit import (`MountForImport`) also hands the drive to the kernel's `ntfs3` and `hfsplus` drivers, read-only and after the same checks; the risk of a parser bug in those two is accepted too, for that one act. Identify, plug-in, recordings and sync still mount vfat and exfat only.
2. **Measured facts about the recorder (R1).**
   - **A split is told by the size of the `data` chunk, not of the file:** a full part has exactly 2,146,404,096 B of audio. A file edited afterwards (a trailing `cue ` chunk) is bigger and its audio is not.
   - **An edited file is one with chunks after its audio.** Its modification time is ignored: the edit changed it (260309_0094.wav's is two days late).
   - **The recorder's times are wall-clock readings.** The card stores local time; mounting with `time_offset=0` makes the kernel's seconds those readings read as UTC, whatever the node's own zone, and they are read back as a naive wall clock (`RecorderTime`).
   - **Chain arithmetic is on naive time.** The recorder's clock has no daylight saving, so a recording across the night the clocks change (29 March, 25 October 2026) joins like any other. A reading becomes an instant only at the edge (display of a real time, the future `RecordedAt`), with a configured zone passed in, by one total rule: a reading that happened twice is its first time, one that never happened is taken at the offset before the gap.
   - **The overlap veto replaces §6.4's tolerance.** Sequence, a full data chunk, equal format and the date (same day or the next) decide. The modification times only veto: a file may not start before the one before it ended (four seconds of slack, for two clocks of two-second resolution), nor more than an hour after it (a guard against reuse of a number). A final part's stamp can be late by any amount (260315_0105 is 26.8 s late, the end of a chain of eight), so lateness is not evidence against a join. Skipped for an edited file. **Inherent ambiguity:** a recording that stops exactly at the split size, followed within the hour by a separate recording that is the next number, looks like a split; a manual join and unjoin (R5) cover it.
3. **Clients address a source by capability.** The CLI lists the node's sources, asks each `Describe`, and uses the one whose capabilities include `Devices`; none or several is an error that says so. No client names the `usb` source.
4. **Wire shape.** `DevicesRequest` and `DevicesResponse` are tagged `op`, with struct variants, so a response mirrors its request. `DeviceRef` is a kernel name or a label (`Kernel` is tried first, and also matches a label case-insensitively); it is a string on the wire.
5. **`device_registry`** is created now with the marker read (`/.mdma/device.json`). The registry model and store and the pure `identify` arrive with U2.

## Amendment, 2026-12-01 (slice 3a, U2: registration)

1. **`WriteMarker` is the only write path to removable media in this slice.** It is an additive admin request, `WriteMarker { device: KernelName, device_id: DeviceId, diskseq: DiskSeq }`, answered `MarkerWritten { unmount_error: Option<String> }`. It replaces §3.3's general read-write mounting for the registration marker.
   - `Mount { mode: ReadWrite }` stays refused. A client cannot ask for a read-write mount.
   - The request names the medium the client listed: `diskseq: DiskSeq` (a newtype in `removable_media`, used in `RemovableDevice`, the admin pins and mdma-usb's sightings). mdma-admin scans and validates the device first, and if the device holds another medium now it refuses, before mounting anything: "the medium in sda1 is not the one that was listed; list again". Without this a card swapped between the poll (every 2 s) and the request would get the marker. mdma-usb refuses a medium that reports no `diskseq`, and notes a marker in its table only for the medium it wrote it to.
   - mdma-admin then mounts the device read-write itself, through the same code as `Mount`: the same sysfs checks (removable, USB, vfat or exfat, medium present, no holders, no foreign mount), the same root and mount-point checks, and the same `diskseq` pin, re-read after the mount. The flags are `nosuid,nodev,noexec`, with no `ro`. The mode follows from a private purpose (`Read` or `WriteMarker`), so only the marker write can name read-write.
   - A read-write mount is root-only: `uid=0,gid=0,fmask=0177,dmask=0077`. The read-only mount stays readable by group `mdma` (`fmask=0337,dmask=0227`).
   - It writes exactly `/.mdma/device.json` and nothing else. The JSON is built in mdma-admin from the typed `DeviceId` (`{"version":1,"device_id":"<uuid>"}`); mdma-usb sends no file content and no path.
   - The write is atomic: `.mdma` is made if missing (one `mkdir`), then a temporary file beside the marker is written, synced and renamed over it, and the directory is synced. If `.mdma` or the marker is a symlink, or a file where the directory goes or a directory where the file goes, nothing is written.
   - The mount is given back whatever happened, after the fsynced write, with a detach if it is busy. A marker that is written but whose unmount fails is not a failed write: the answer is `MarkerWritten { unmount_error: Some(cause) }`, and mdma-usb registers the medium and logs a warning. A device already mounted is refused until it is unmounted: the mode never changes under a mount.
   - The card clear (§8.4) and stick sync (ADR-019 §4) will each need their own narrow operation. They do not reopen the general `ReadWrite` mount.
2. **Registration order and adoption.** The marker is written before the registry, so a crash in between leaves a marker that no registration points at. That medium is `Unregistered { marker: Some(id) }`, never a `Conflict`, and registering it adopts the id and writes nothing to the card. This is also the path for a card that already carries a valid marker (the spike marker `5b1ce000-0000-4000-8000-000020261201`).
3. **`identify` is pure and sits in `device_registry`.** `identify(&Registry, &[Reading]) -> Vec<DeviceState>`, where a `Reading` is what mdma-usb saw of each attached medium (unreadable, or its marker and suggestion). Two media carrying one id are `Conflict`, registered or not. mdma-usb's table keeps what was *seen* and works the state out when it is read, so a registration shows at once and nothing is mounted again for it.
4. **The registry** is `/metadata/usb/registry.json`: `{"version":1,"registrations":[{id, name, role, registered_at}]}`, written atomically by mdma-usb alone, mode 0600 in a 0700 directory. A missing file is an empty registry. A file that cannot be read or understood stops the service: it is never replaced by an empty registry. `role` is `{"role":"recordings"}` flat in the entry, an internally tagged enum, so a role can gain fields (the recorder profile, with R2) without changing what is written. `last_label` (§2.5) is not kept yet.
5. **The CLI** is `mdma usb register <device> --role recordings [--name <name>]`. The name defaults to the label, else the kernel name. `mdma usb devices` lists a registered medium as `Recordings: DR-40X (registered)`. Registering a medium that is already registered with the same role answers with its registration and changes nothing; with another role it is refused (there is only one role yet).

## Amendment, 2026-12-02 (slice 3b.1b: subject facts)

1. **`WriteSubjectFacts` (§6.6).** `LibraryRequest::WriteSubjectFacts { layer: LayerName, subject: Subject, facts: Vec<ServiceValue>, source: FactSource }` is answered `LibraryResponse::FactsWritten { count }`.
   - `Subject` (in `music_facts`) is `Content(CanonicalHash) | Recording(RecordingId)`. Its `entity()` and `parse_entity()` are the one place `recording:<uuid>` is made and read; on the wire a subject is its entity string. `RecordingId(Uuid)` is in `music_primitives`, beside `ContentHash`.
   - `ServiceValue { key: ServiceKey, value: OpaqueValue }` is ADR-035 §2.1's service fact: the key is `<namespace>.<name>`, the value JSON of at most 64 KiB, both validated on the wire. Its wire form is `{"t":"Service","v":{"k":"<key>","v":<json>}}`, tagged like `MusicValue`, so every fact line is uniform. It is not a `MusicValue` variant.
   - The library never reads a key or a value. It writes one ACID `WriteFacts` batch per call, under the given `source`.
   - Refusals are typed `ProtocolError`s: `ServiceFactsToOwnedLayer` for `layer: Library`, and `RecordingOutsideRecordings { layer }` for a recording subject in any layer but `Recordings`. A layer with no log is `LayerAbsent`, as for every layered write. The console maps both refusals to 422.
   - Retract, read and fold of service facts are not in this slice.
2. **Layout is not in a role crate (§5.2).** `TakeLayout { takes(), take(hash, StoredAs), staging(), cache() }` is in `recordings_facts::layout`: path functions only, with no I/O.
3. **`recordings_facts` is pure** (serde, chrono, uuid, `music_primitives`, `music_facts`). It holds the `recordings.*` typed values, `SourceDevice(Uuid)` (`usb_protocol` converts from `DeviceId`), the layout, and `RecorderTime`, which moved from `recorder_import::time`. `recorder_import` re-exports it, so its callers are unchanged. `PcmHash` is `music_primitives::PcmHash`, which has no heavy dependencies.
4. **Values of different sources combine on read (slice 3b.2).** The fold (`library_projection::recordings`) holds one current value per (subject, key, source identity), as ADR-035 §2.4 says: an assert replaces it, a retract equal to it clears it, and nothing replaced comes back. A reader takes the latest current value across sources, in stream order. `recordings.imported` is a set.

## Amendment, 2026-12-02 (slice 3b.3a: mount leases, role profile, injectable chain rules)

1. **Reads are mount leases (§3).** `Mounts::with_mounted` held one global lock for the whole read, so an import of hours would have blocked the poll thread and every status request. Mounting is now a lease: `Mounts::lease(device, diskseq) -> MountLease`, with `MountLease::path()`; `with_mounted` is a lease, a read and a drop.
   - The lock covers the admin `Mount`/`Unmount` calls and the holder count of each device, never a read.
   - A device is mounted by its first lease and unmounted when the last is dropped. A second lease of the same medium (the same `diskseq`) shares the mount and asks nothing of the admin service.
   - A lease for another `diskseq` while the device is held is refused with the typed `MountError::BusyWithAnotherMedium`. A lease whose medium is no longer the one held when it drops leaves that mount alone.
   - `write_marker` is refused (`MountError::Leased`) while the device has any lease: the admin service would mount the card read-write under the reader.
   - An unmount that fails when the last lease drops is logged as a warning and never panics; the reads that were made stand.
2. **`Role::Recordings { profile }` (§2.5).** The profile defaults to the DR-40X when absent and is always written. `mdma usb register` takes `--profile <name>` (a `RecorderProfile` id); when it is not given the CLI sends the DR-40X, the only recorder profile there is. Suggesting the profile from the card (as the node's `RoleSuggestion` already does) moves into the register request when a second profile exists.
3. **`ChainRules` are injected (§6.4).** `RecorderProfile::rules() -> ChainRules { split_data_size, max_overlap, reuse_guard }` is the only place the DR-40X's numbers (2,146,404,096 bytes, 4 s, 1 h) live. `group_chains(&ChainRules, ..)` and `CardFile::is_full(&ChainRules)` take them, so tests group a few kilobytes of audio instead of 2 GB files.
4. **`Mint::recording_id()`** mints a `RecordingId` beside the device id: a random UUID on the node, a counting one in tests.

## Amendment, 2026-12-02 (slice 3b.3b: the planner, the take store, identify-later)

1. **The planner (§6.5) is `recorder_import::plan`**, pure. `plan_import(&ChainRules, files, known, recordings) -> ImportPlan` returns the chains in sequence order, each with an `Assignment` (`New`, `Existing(id)`, `Conflict(ids)`) and per part `Copy` or `Known(take)`.
   - `known` is keyed by `TakeKey { name, file_len, modified }` and carries `KnownTake { take, recordings: Vec<RecordingId> }`: every owner, not one, so two owners are a `Conflict`.
   - `PlannedChain::parts_to_write(done)` says what to write to `recordings.parts` once `done` parts are stored: only a strict extension of the recording's current parts, never a removal. A failed part stops its chain, so what is written has no gap.
   - `space_needed(plan)` is the sum of three quarters of each copy (per file, rounded down), three times the largest copy, and 1 GiB (**amended 2026-12-02, slice 3b.4e: four times the largest copy**, the overlap staging bound). **An import that copies nothing needs nothing** (the brief's formula would have refused a re-run on a nearly full disk).
2. **`known_takes(rows, device)` and `known_wavs(rows)` live in mdma-usb (`known.rs`)**, which can see both `TakeRow` and the planner. The first answers "imported from this card already" from `ListTakes { device: Some(card) }`; the second is the cross-device index (WAV hash to take, from `encoded_from` and from takes kept as WAVs) from `ListTakes { device: None }`, for the dedup step.
3. **`take_store` (§5, §6.5) is a component**: no USB, no facts. `TakeStore::{open, sweep, stage, store, discard, available}` as in the brief, with `Staged` and `StoredTake { take, stored, path, info: TakeInfo }`. Differences from the brief:
   - `available()` and `with_free_space` use `ByteSize`.
   - `stage` reads at most `expected_len + 1` bytes, so a card file that grows is a length mismatch, not an endless read. After any `StageError` the partial stays for `sweep`.
   - No recording is lost for being unusual: a refused WAV is always kept. `TakeInfo.pcm_hash`, `format` and `frames` are `Option`s; when the audio cannot be identified they are `None` and `refusal` carries both reasons (`<encoder refusal>; audio not identifiable: <cause>`). Such a part still lists, with no duration, and the recording's duration is then unknown.
   - A kept WAV is hashed again before it is promoted, so `takes/<hex>.wav` is named by its content as `.flac` is (`CopyMismatch` otherwise).
   - `format` and `frames` of a FLAC take come from the staged WAV's header; `Verified` does not carry them.
   - `store` checks `Verified.source_content_hash` against the staged SHA-256 before it promotes anything (`CopyMismatch`).
4. **A device held for another medium is identified later (§3).** `observe` no longer reports `BusyWithAnotherMedium` as a settled `Unreadable`: the `Seen` is marked `pending`, and the poller re-identifies pending media at its next quiet poll (one `ListRemovable`, only while something waits), so a card swapped under an import is found once the lease is dropped, without a change event. A medium that has gone or changed again is left to its own change event.

## Amendment, 2026-12-02 (slice 3b.3c: the importer, its worker, the protocol and the CLI)

1. **`recordings_protocol` (§8) is a component** (deps: `usb_protocol` for `DeviceRef` and `DeviceId`, `storage_primitives::ByteSize`, `music_primitives::RecordingId`). `RecordingsRequest { StartImport { device: Option<DeviceRef> }, GetImportStatus, StopImport }` and `RecordingsResponse { ImportStatus { status }, Error { error } }` are tagged `op` and travel as `SourceRequest::Recordings` and `SourceResponse::Recordings`, behind `Capability::Recordings` (`RequestKind::Recordings`). mdma-usb advertises it. `ImportStatus` is `Idle | Running | Finished(ImportSummary) | Stopped | Failed { error, progress }`, tagged `state`; the last status stays until the next import starts. `ImportError` is typed (`NoRecorderAttached`, `SeveralRecordersAttached`, `NotRegistered`, `AlreadyRunning`, `NotEnoughSpace`, `CardRemoved`, `MediumChanged`, `MarkerMismatch`, `ReadFailed`, `CopyMismatch`, `Library`, `Environment`) and carries the text the CLI shows.
2. **The import is `Importer::run_once`, synchronous**, in `projects/mdma-usb/src/import`. **Amended 2026-12-02 (slice 3b.4e): a run is two stages, not one sequence per part, and the lease is not held to the end; see the 3b.4e amendment.** As first built, one run was: sweep `staging/`; require a registration of the card's id with role `Recordings` (its profile gives the rules); take **one** read-only `MountLease` for the whole run; require that the card still carries the registered marker (`MarkerMismatch` otherwise); scan the card; ask the library for this card's imports (`ListTakes { device }`), for every WAV from any card (`ListTakes { device: None }`, the dedup index) and for the recordings (`ListRecordings`); plan; refuse the whole run with `NotEnoughSpace { need, free }` if `space_needed(plan) > available()`; then the §3 crash order per part. The lease is dropped when `run_once` returns, and `staging/` is swept on every ending except a simulated crash.
   - A part is re-stat'ed (length, modification time, and the `diskseq` of the medium through the sysfs snapshot) before the copy and again after it. A card file that changed is a **part failure**: its chain stops for this run, the failure is listed in the status, and the run goes on with the next chain.
   - A WAV the library holds a take of already (same hash from any card, or a take kept as a WAV) is discarded after hashing and only gets a new `recordings.imported` on the existing take. A second copy of a file on one card, or a copy of the card on another, therefore stores no blob.
   - The take batch is `recordings.take` then `recordings.imported`; the recording batch is `recordings.parts` (only when `parts_to_write` says it extends the recording), and, in the batch that mints the recording's id (`Mint::recording_id`), `recordings.origin` and `recordings.recorded` (`At(started)` or, for an edited first part, `Date`). A chain in conflict copies and states its takes and touches no recording; the conflict is reported in the summary.
   - These stop the **run**: a missing or old `flac`, a write the machine cannot make, a copy that does not match what the encoder read (`CopyMismatch`), the library unreachable or refusing, a read error on a card that is still there (`ReadFailed`), and a card that went away. Nothing restarts by itself; running the command again resumes, because the planner reads the facts.
   - `known_takes` and `known_wavs` (`known.rs`) are now used; `known_wavs` is updated after each store, so two equal files of one card are deduplicated within the run. The plan is made once, so the known-take map is not updated.
   - **A dedup hit counts toward the chain's assignment.** The run keeps, beside `known_wavs`, which recordings hold each take (`TakeRow.recordings`) and each recording's parts, and re-decides a chain's assignment while it runs (`recorder_import::parts_to_write` is the one rule; the importer passes it the effective assignment and current parts). A chain with no recording whose part is a take that one recording holds joins that recording (and states nothing if the chain does not extend it); a take in several recordings makes the chain a conflict; a chain that has a recording and meets a take of another is a conflict, and states no more parts. A take in no recording (a torn earlier run) leaves the chain new. So a duplicate file, under another name or from another card, adds an import record and creates no recording, and the next run finds no conflict that the importer made.
   - **The take store is opened by each run** (`TakeStore::open` is an idempotent mkdir and permission set; the run's sweep replaces a startup sweep). A store that cannot be opened is `ImportError::Environment` for that import; mdma-usb does not exit and still lists and registers media.
3. **`RecordingsLibrary`** is the importer's view of the library: `list_takes`, `list_recordings`, `write(subject, facts)`. `IpcLibrary` is `library_ipc_client` over `ipc:///run/mdma/library.sock` (flag `--library-socket`), writing `WriteSubjectFacts` into the `recordings` layer as `mdma-usb`. The test fake folds every write through the real `RecordingsProjection` and answers reads from it.
4. **The worker** is a thread called `usb-import`, started by `StartImport`, which answers at once with the import running. `ImportSupervisor` chooses the card: the one attached, registered `Recordings` medium, or `--device` (a label two cards share is `SeveralRecordersAttached`, an unknown or unregistered one `NotRegistered`; an unregistered recorder-looking card is named, since registering is what is missing). `AlreadyRunning` wins over every other refusal. `StopImport` is cooperative: `stage` checks the cancel flag before each buffer (a copy in progress is dropped), and the run checks it between parts. **Amended 2026-12-02 (slice 3b.4e):** the buffer is 4 MiB, and the stop is per stage (3b.4e amendment). The original rule was **between buffers and between takes**: an encode in progress (flac, possibly minutes) finishes first and its take is stored. Killing the flac child is a later improvement. A panic in the thread becomes `Failed(Environment)`; the lease is dropped by the unwind.
5. **Priority (§5):** `priority::lower_this_thread()` runs first on the import thread: `setpriority(PRIO_PROCESS, gettid(), 19)` and `ioprio_set(IOPRIO_WHO_PROCESS, 0, idle)`. Unprivileged, per thread, inherited by `flac`; a failure is a warning. The tests read both back from the kernel on the import thread (and the I/O class only where the sandbox lets them).
6. **Card pulled (§4):** the poller calls `ImportControl::cancel_and_wait(disk, Cancel::CardRemoved | MediumChanged, 10 s)` for a disk that was removed or changed, *before* it looks at the reader again. The import sees the cancel flag, ends, drops its lease and clears the running mark, in that order; the poller then identifies the new card. A wait that runs out (an encode in progress cannot be interrupted) is a warning, and the new card is identified when the lease is dropped (3b.3b's pending identification). **Amended 2026-12-02 (slice 3b.4e):** `cancel_and_wait` waits for the card to be given back (`CardHold`), not for the end of the run, so `CANCEL_WAIT` no longer runs out during an encode. An import that already gave its card back is left alone. A read error is `CardRemoved` if the disk is gone from the sysfs snapshot, `MediumChanged` if its `diskseq` changed, else `ReadFailed { name, cause }`. No facts are written for a partial take, and there is no automatic restart on reinsertion (gated on the removal/eject work).
7. **Fault injection** is an injected `Observer` (`Observer::reached(step, take)`), not a cfg: the production observer does nothing, and a test's can return `Aborted`, which ends the run on the spot as a crash would (no discard, no sweep). The steps are `Copied`, `Staged`, `Handed` (3b.4e), `Encoded`, `Stored`, `TakeFactsWritten`, `RecordingFactsWritten`. **Amended 2026-12-02 (slice 3b.4e):** the `Observer` is `&self` and `Sync`, as two stages call it. `stage` and `store` are single calls of the take store, so `Copied` and `Staged` leave the disk alike, as do `Encoded` and `Stored`; they are separate steps because the importer does separate things there.
8. **CLI:** `mdma recordings import [--device <ref>] [--status] [--stop]`, found by `Capability::Recordings` (none or several is an error that says so). It starts the import and polls every 2 s. The speed and the time left are the CLI's own average over what it has seen of the byte count; the formatters and the poll loop (injected clock and sleeper) are pure and tested. A terminal rewrites one line per take; anything else says a take when it changes and at most every 30 s. Ctrl-C only stops following (`Detached: the import continues on the node; mdma recordings import --status`). The node reports a phase `Verifying`, which the take store cannot distinguish from `Encoding` (one call does both), so the importer reports `Copying`, `Encoding` and `Storing`.
9. **Package:** `mdma-usb` depends on `flac>=1.5` (amended 2026-12-02, §5.7). It runs as `mdma`, like the library, which it reaches directly on its socket, and `/music/recordings` is created by the package's INSTALL for that user.

## Amendment, 2026-12-02 (slice 3b.4e: overlapped import)

The first import ran copy, hash, encode and checks in turn on one thread, and the card sat idle while a take was finished. The run is now two stages. Its measurements are in the 2026-12-03 amendment below.

1. **Two stages (replaces 3b.3c items 2 and 4's single sequence).**
   - **`usb-import-copy`** is a scoped thread spawned by `usb-import`; it inherits nice 19 and the idle I/O class. It owns the card as `OnCard { lease, hold }` (the lease drops first, then the `CardHold`), and for each part to copy, in plan order, it re-stats the file, stages it (the hashing is in that pass), re-stats it again, and hands it over. A chain that failed is skipped.
   - **`usb-import`** (the finishing stage) walks the plan in order, `Known` parts included. For each copied part it takes the hand-over, then runs dedup or `store`, the take facts, `decide_parts` and the recording facts, then discards the staged WAV. It never touches the card. The facts of two chains are therefore written in plan order.
   - **Hand-off** is a rendezvous (`import/handoff.rs`): `put` returns once the finishing stage has taken the item, so the copy is at most one take ahead. Staging holds the take being finished (WAV, FLAC and rebuilt WAV, about 2.75×) and one copy (1×): 3.75×, which is why the space bound is 4× (§5.5). A deeper queue would copy further ahead and win nothing, since the stages are bound by the slower of the two. Waits poll the stop condition every 100 ms.
   - **The card is given back once the last copy is made** (before the last hand-over when no later copy remains). A card pulled after that no longer stops the run: the remaining takes are finished from staging.
2. **Cancel, halt, chain stop.**
   - The copy stops between buffers and never hands off after a cancel; a take copied but not handed over is left to the sweep. The finishing stage completes the take it holds (an encode in progress finishes); a copy made after it is never taken and is removed by the end sweep.
   - **A take belongs to the finishing stage once it has been taken.** Before that it is a copy, and a stop or a pulled card drops it (swept).
   - **Halt rule:** the finishing stage ending (however it ends: success, stop, error or panic), or an `Aborted` from either stage, halts both; a copying-stage error alone (a pulled card) does not, so the finishing stage completes the take it holds.
   - **Result combining:** `Aborted` wins (and nothing is swept); otherwise the first finishing-stage error (it is earlier in plan order); otherwise the copying error; otherwise `Ok`; a finishing stage left waiting by a copying stage that ended without error is `Failed(Environment)`. A pulled card is `Failed(CardRemoved)` with `takes_done` counting the take that was finished.
   - A part that fails in the finishing stage adds its chain to a stopped set shared with the copy, so a later part of that chain that is already staged is discarded and never stated. A part that fails in the copy (file changed, length mismatch) is handed over as a failure, so the finishing stage sees it in plan order, and later chains go on.
   - The end sweep runs after both stages have joined.
3. **`ImportControl` separates reading the card from running.** `running` stays set until the finishing stage ends, so the status stays `Running`; `reading` is set by `begin` and cleared when the `CardHold` drops. `cancel_and_wait` waits only while the disk is being read.
4. **Copy at card speed (`take_store::stage`).** A reader thread (`take-store-read`) reads 4 MiB buffers, two queued, with spent buffers returned for reuse (at most about 16 MiB in flight); the calling thread writes, hashes (SHA-256 and the streaming PcmHash), keeps the head and tail, reports progress once per buffer and checks cancel before each. The head hash comes from the first MiB of an accumulator, not the first chunk. The importer asks `posix_fadvise(SEQUENTIAL)` first; a failure only logs at debug.
5. **Protocol (all additive, `#[serde(default)]`, no shim for an old CLI against a new node, decided 2026-12-02).**
   - `ImportProgress.current` is the take being copied, or copied and waiting to be taken; `ImportProgress.finishing: Option<CurrentTake>` is the take the finishing stage works on (`Encoding`, `Storing`).
   - `CurrentTake.bytes: Option<ByteSize>` is the card file's length.
   - `DoneTake.finish_seconds: Option<u64>` is the finishing stage's work time for the take (waiting not counted); `DoneTake.seconds` stays wall time from the start of the copy. `DoneTake.budget: Option<Budget>` with `Budget { Full, Quiet }` is the budget the encode ran with.
   - `TakeRecord` gains the phases `handoff` (the copy waiting for the finishing stage to take the take; non-zero when playing) and `idle` (the finishing stage waiting for a take; non-zero when idle).
   - Progress is one board behind a mutex; each stage changes its own fields and reports a snapshot under the lock. `reached` is called with no lock held. Each take's finishing work runs in a `take` tracing span, so budget log lines name the take.
6. **CLI ETA (§8, 3b.3c item 8).** The line gains `take ~X left · all ~Y left`. The finishing rate is kept per `Budget` (Σ `finish_seconds` / Σ bytes of the done takes seen in the run); a budget with no rate yet uses the latest rate of any budget, and with none the ETA is unknown. The take ETA is the later of the copy finishing and the finishing stage freeing up, plus the estimate for the take being copied; the overall ETA is the remaining bytes at the overall speed, never below the take ETA. Only what is known is shown, and the word `ETA` is gone. `(N encoding|storing)` appears inside the copy line; with nothing copying the line is keyed on the finishing take (`[25/25] … encoding  take ~50s left · all ~50s left`). Every printed hint (`--status`, `--stop`, continue/retry/resume) repeats the `--node` given on the command line; with `MDMA_NODE` or discovery it is the short form; `--device` is not repeated. This applies to all node-bound CLI hints, not only recordings.
7. **Decisions (Joakim, 2026-12-02).**
   - **D5 (a):** `Quiet` stays one finishing thread with the copy beside it (about 1.3 cores). Also running the encode of the next take beside the checks of this one under `Quiet` was rejected: about 2.3 cores, a three-stage pipeline and about 1.75× the staging. Revisit only if imports while playing matter.
   - **D6:** two progress slots with no compatibility shim; an old CLI shows nothing for the last take's encode.
   - **D7:** `Full` stays at `-j(cores − 1)`. It drops to `-j2` only if the 0.49.0 measurement shows the idle copy under about 19 MB/s.

## Amendment, 2026-12-03 (measured: import speed, 0.47.0 to 0.49.0)

Measured on stage2 (Pi 5), DR-40X over USB 2.0, one full 2.1 GB part. Seconds; copy rate in MB/s in brackets.

| version, budget | copy | encode | checks | after copy | total |
|---|---|---|---|---|---|
| 0.47.0 (before 3b.4c/d) | 105.0 (20.4) | 95.6 (`-8 --verify`, 1 core) | serial | n/a | 307.6 |
| 0.48.0 idle, Full `-j3` | 133.0 (16.1) | 29.3 | about 45, parallel | 74 | 207.0 |
| 0.48.0 playing, Quiet `-j1` | 133.8 | 89.7 | 78, serial | 168.3 | 302.1 |
| 0.49.0 idle, Full `-j3` | 99.1 (21.7) | 29.9 | 44.0, parallel | 75.3 | 174.3 |
| 0.49.0 playing, Quiet `-j1` | 99.2 (21.6) | 87.8 | 76.4, serial | 164.7 | 263.9 |

1. **The 0.48.0 copy regression** came from hashing inside the serial copy loop. In 0.49.0 the copy is back at card speed, about 21.7 MB/s.
2. **Overlap (3b.4e).** The next part is copied while the previous one finishes, so the steady state on a multi-part card is max(copy, finish) per part: about 99 s idle (copy-bound) and about 165 s while playing (finish-bound). This matches the plan's about 105 s and about 170 s.
3. **Whole runs on 0.49.0.** 2 takes, 2.62 GB, nothing playing: 3 min 11 s. 2 takes, 3.01 GB, while playing: 5 min 31 s.
4. **Playback priority held.** `pw-top` ERR stayed 0 throughout the playing run (Fosi Q6, quantum 1024 at 48 kHz). No underruns in the logs or dmesg, and mdma-audio BUSY peaked at 35 µs. 0.48.0 also showed zero xruns idle, playing and paused.
5. **D7 check.** The idle copy rate, 21.7 MB/s, is at least 19 MB/s, so `Full` stays at `-j(cores − 1)`.
6. **Notes.**
   - The budget is decided when the first take starts finishing, not at import start.
   - In `Quiet` mode three cores sit idle, a conservative choice.
   - A 0.49.0 import of Joakim's mix on prod (2 parts) completed with no issues, after Update all from 0.44.0.
   - A whole-card import (66 WAVs, 77 GB, 36 recordings) has not been timed; the per-part figures above give the estimate.

## Amendment, 2026-12-03 (selective import: one recording of the card)

An import of the whole card runs for hours. A person who wants one recording now can ask for it alone.

1. **Selector.** `mdma recordings import --take <NAME>`. NAME is the file name of any part of the recording, with or without `.wav` (`260302_0090` or `260302_0090.wav`). It is parsed at the argument boundary into `TakeName` (`FromStr`, with `InvalidTakeName` for what is not one), which lives in `recordings_facts` with the other facts and is re-exported by `recorder_import`, and the import covers the whole chain that contains that take, every part in plan order. The chain rules are unchanged: a short take the recorder restarted at once is a recording of its own, not part of the one before it. `--take` cannot be combined with `--status` or `--stop`.
2. **Where the plan is cut.** `recorder_import::select_recording(plan, take)` is pure: it keeps the one chain that has the take among its parts, or returns `TakeNotOnCard`. The importer calls it between `plan_import` and `space_needed`, so the space check, `takes_new`, `takes_known`, `bytes_total` and the progress are about that chain alone. After that the run is the same code as for the whole card: the sweep, stop, cancel, card pull and encode budget are unchanged. A chain that is imported already plans as all `Known`: it copies 0 takes, needs 0 bytes and ends `Finished` ("Nothing new to import from DR-40X (3 takes already imported)").
3. **Protocol fails closed.** The request is a variant of its own, `RecordingsRequest::StartImportRecording { device, take }`, not a field of `StartImport`. A field with `#[serde(default)]` would be dropped by a node that does not know it, and the node would import the whole card. A node from before this slice gets an unknown `op`, cannot parse the request and answers `SourceError::Unsupported("unparseable request: ...")`, which the CLI shows as the failure; the CLI never falls back to `StartImport`. This is tested against an enum that lacks the variant, against the node's own handling of an unknown `op`, and against a CLI that is refused. The two requests share the answer (`ImportStatus` running, or an `Error`).
4. **`TakeNotOnCard { take }`.** The card is read on the import thread, so the node answers `Running` at once, and a take the card does not have ends the import as `Failed { error: TakeNotOnCard, progress: None }` before anything is copied or written. The CLI prints `Import failed: no take named 260302_0090.wav on the card; name the file of any part of the recording` and exits 1. A take that is on the card but could not be read (a corrupt header) is not "not on the card": the failure is `ReadFailed { name, cause }`. The summary of a selective import lists only the unreadable files of its recording, those numbered from its first part to one after its last (an unreadable next part is probably its continuation); other recordings' unreadable files are left out. On the wire a take is its file name (`"260302_0090.wav"`, read with or without `.wav`), like every other take reference of this protocol, in the request, in `TakeNotOnCard` and in `selection`; the card listing keeps its own form. `ImportProgress` and `ImportSummary` carry `selection: Option<TakeName>` (`#[serde(default)]`: absent means the whole card), set from the start of the run, so that `--status` of a stopped import can say how to resume it.
5. **A later full import picks up the rest.** What a selective import writes for its chain is what a full import would have written (the same takes and the same recording facts; the recording id is minted when the chain's first part is stored, so each run mints its own, and the id is only the same as a full run's where that run happens to store the same first part). A full `mdma recordings import` afterwards finds those takes known and imports only the other chains, with no conflict and no duplicate import records. The hints to run it again (stopped, failed, retry, resume) repeat what the import was of: `mdma recordings import [--device D] --take <file name>` for one recording, and the bare command for the whole card. The hints that ask how it goes (`--status`) are the bare command either way.

## Amendment, 2026-12-03 (slice E6a: the render job on the node)

The node side of the recording export, in mdma-usb. The console route and `mdma recordings export` are slice E6b. The decisions that are not in §7 and §9 above:

1. **A separate status.** `RecordingsRequest::{StartRender, GetRenderStatus, StopRender}` and `RecordingsResponse::{RenderStatus, RenderRefused}`, with `RenderStatus::{Idle, Running, Finished, Stopped, Failed}` mirroring `ImportStatus`. The last status stays until the next render starts. The request answers at once with the job running; a recording that is not found, a part that is not ready or a library that is down end the job as `Failed` with a typed error, not the start as a refusal (the library is read on the job's thread, like the card is on the import's).
2. **Every new request fails closed.** Each is a variant of its own, so a node from before this slice cannot parse it and answers `SourceError::Unsupported("unparseable request: ...")`; a render is never read as another request. Tested against an enum of the requests of the node before it, for each of the three.
3. **`ExportFormat` and `Normalize` go over the wire** with a pinned form: `{"flac": {"rate": {"limit": 48000}, "depth": {"max": 24}}}`, `{"mp3": {"bitrate": 320, "rate": "auto"}}`, `{"peak": {"target": -3.0}}` or `"none"`. A rate, a depth and a bit rate are plain numbers that are checked when read: a format that does not fit is refused at the wire.
4. **Cancel and progress** are in the shape `TakeStore::stage` has: a `cancel: &dyn Fn() -> bool` asked before each block and a `progress: &mut dyn FnMut(u64)` told the frames done, with `Plan::frames` as the denominator. `recording_render` has `measure_observed` and `render_normalized_observed`, and `RenderError::Cancelled`; `audio_transcoder` has `transcode_with` and `TranscodeOptions { threads, low_priority, cancel }` (one runner, not a fork), and `TranscoderError::Cancelled`. A cancel while ffmpeg runs kills it.
5. **Keys live in `recordings_facts`** (`PartsKey`, `MasterKey`, `ExportKey`, and the cache paths in `TakeLayout`), so that the console builds the same names; the digests are pinned by a test, since a changed encoding orphans every cached render. `RENDER_VERSION` (`recording_render`) and `OUTPUT_VERSION` (`audio_transcoder`) are bumped when what is written for the same key would change.
6. **`PartInfo` carries the PcmHash** the take store proved (`pcm_hash`, absent from an older node), which a render checks every part against; a part that is not a FLAC, has no identified audio or is gone from the take store is `PartNotReady { take, reason }`.
7. **Packaging.** `ffmpeg` is a dependency of the `mdma-usb` package.

## Amendment, 2026-12-03 (slice E6b: the download route and `mdma recordings export`)

The last piece of the recording export: the console serves the file, and the CLI asks for the render, follows it and downloads it. §9.1 and §9.4 above are amended by:

1. **The route** `GET /api/recordings/{id}/renders/{key}`:
   - **400** for an id or a key that is not one (the key is 64 lowercase hex digits); the file is found by `TakeLayout::find_export`, under the node's music root, whatever its extension (the key does not say it);
   - **200** or **206**: the file is served from disk by `ServeFile` (never read into memory), with the content type from the file's extension, `ETag: "<key hex>-<mtime nanoseconds>-<length>"` and `If-Range` honoured against it, and `Content-Disposition` carrying a friendly name. The ETag says which bytes, not only which render: a render of the same key made again (after an ffmpeg upgrade, say) may differ, and a resumed download must never splice two such files together. The friendly name is looked up in the library only for a request without `Range`;
   - **409** `{error, status}` when there is no file and the recordings source (found by its `Recordings` capability, not its name) says the render running now is of this recording; `status` is the render's `RenderStatus`;
   - **404** when there is no file and none is being made: an export a newer one of the recording superseded, or one never made. A source that cannot be asked is the same 404: the file is not there. The client renders again, which finds the export if nothing changed;
   - the route is not gzipped (an `audio/` content type, which the compression predicate excludes), so `Content-Length` and `Range` stay true.
2. **The download name** is `<artist> - <title>.<ext>`, `<title>.<ext>`, or `recording-<date>.<ext>` (the stated date, else the recorder's day), with what a file system refuses replaced by `_`. It is `recordings_facts::download_file_name`, one function that the console (for `Content-Disposition`, with RFC 6266 for non-ASCII) and the CLI (for the file it writes) both call, from the recording's metadata as the library has it. When the library cannot say, the console names the download after the file in `cache/`.
3. **The CLI** `mdma recordings export <ID-PREFIX> [--format flac|wav|aiff|mp3] [--rate keep|44100|48000|88200|96000] [--depth keep|16|24] [--bitrate 128|192|256|320] [--normalize none|peak|peak:<dBFS>] [-o DIR]`:
   - the four format flags parse together into one `ExportFormat`; an MP3 at `--rate 48000` or `keep` is `Mp3Rate::Auto`; the defaults are `ExportFormat::RECORDING_DEFAULT` and `Normalize::default()`;
   - the id prefix is resolved against the library's own list, as `recordings set` does;
   - before it starts it warns when the predicted file is over 4 GB: `pcm_output_size` for WAV and AIFF (from the parts' format and the recording's length), the bit rate times the length for MP3, nothing for FLAC;
   - it sends `StartRender`, then asks `GetRenderStatus` every two seconds and matches each status to its request by recording, format and normalization (the last render's status stays, and another client may have started one since). Ctrl-C while it follows the render sends `StopRender`; Ctrl-C during the download (which never looks at the flag) ends the command at once with its default effect and keeps the part and its ETag to resume from. An export that Ctrl-C ended exits with code 130;
   - when finished it downloads with `download_to` (resumable, `Range` + `If-Range`, renamed into place whole) into `DIR`. A **404** starts the render again once; a second is an error. A **409** is waited out (asking the render's status for the live line, then the route again; Ctrl-C there ends it without stopping a render that is not this command's);
   - it prints the path (saying "Replaced" when a file of that name was there), the size and the gain applied, and warns when samples were clamped; a typed `RenderError` is said in words that name what to choose (`CoverUnsupported`: flac, aiff or mp3; `TooLarge`: flac). Every hint repeats the `--node` the user gave, and the "export again" hint repeats the whole request as explicit flags.

## Amendment, 2026-12-03 (the recordings bin: delete a recording, slices D0 to D4)

§11 says the bin is facts and what purge does; this amendment fixes the key, the states, the meaning of purge, the order of a purge and how a restore brings audio back. §6.2's "bin state" and §11.2 are amended by it. The numbering of the slices is D0 this ADR text, D1 the fold and the lists, D2 bin and restore of a binned recording and the CLI, then D3 and D4 (restore of a purged recording, purge and empty), D5 (masters per recording), D6 the console and D7 the proof on the nodes.

1. **The key is generic: `library.lifecycle`.** One service fact, `Binned | Restored | Purged`, about any subject whose owner gives the states a meaning (a recording first; a playlist later, when the bin of ADR-033 moves to facts). It is not `recordings.*`: the library stores it like every service fact and never reads it, and the meaning is folded once, in `library_projection`, for recording subjects. The typed value is `music_facts::Lifecycle` (a plain snake_case word on the wire: `"binned"`); `music_facts::MusicValue::Deleted` is the owned track fold's own and is not reused.
2. **The state is the latest value, across sources, in stream order.** A subject's state is its latest current `library.lifecycle` value under the fold's rule (an assert replaces that source's value, a retract of an equal value clears it, and the reader takes the latest of what is current across sources). No value, and `Restored`, are *active*. The facts are stated under the **user** source (`write_user_edit`, as `SetMetadata`'s are), so any UI can bin and restore, and a person's bin is told from what an import wrote. The log is never rewritten.
3. **What each state means for a recording.**
   - **Binned:** hidden from `ListRecordings`, listed by `ListBinnedRecordings`, nothing deleted. Undone by `Restored`.
   - **Purged (slice D4 writes it):** *audio deleted for good; the facts stay, and restore can re-import the audio only if the original card still holds the files.* The take blobs and the cached exports were deleted (item 5); the facts stay: the parts, the take facts and import records, the title, date and cover. A purged recording is listed in the bin with `state: purged`. Purge is not undone by the node: if the original card still holds every file, restoring re-imports the takes from the attached card into the **same recording id** (item 6), so its metadata and cover were never lost; if it does not, the audio is gone.
4. **A normal import skips binned and purged recordings.** A card whose takes are held is known whatever the state of their recording: `ListTakes` keeps answering the take, its import records and its owners for binned and purged recordings alike (the fold only hides the recording from the recording lists), which is what stops a re-import, and the importer reads the binned and purged recordings too when it plans. Only `restore` brings a recording's audio back; an import never un-bins and never makes a second recording of a binned one. The planner skips the **whole chain** of a binned or purged owner (a chain whose known parts include one of the recording's: not a copy, not a fact, and not a new continuation part added to the hidden recording), and the import status and summary list each skipped chain with the reason (item 12). The `EncodedFrom` duplicate check (§8.2) applies only when the blob exists: a WAV whose only stored take has no blob is stored again, not found.
5. **The purge order.** Purge works only on a recording in the bin and never runs by itself (no auto-purge). It holds the node's job slot (§9.3). The order is:
   1. write the `Purged` fact;
   2. delete the recording's cached exports and masters (`cache/<recording uuid>.*`, item 8);
   3. delete the take blobs that no non-purged recording uses.

   It is idempotent, so a run that died is finished by the same request or by a sweep when the service starts: a `Purged` recording's leftovers are freed. The covers are **kept** (the fact names them, and cover storage is shared and swept by its own work). Taking the `Purged` fact first means a crash never leaves a recording that looks usable with its audio half gone.

   **As built (slice D4).**
   - **Requests.** `Purge { id }` is answered `Purged { id, freed, takes_deleted, takes_kept_shared }` when the files are gone (the purge is the socket thread's own work: the CLI waits). `EmptyBin` purges every recording in the bin, one after the other, and is answered `BinEmptied { recordings, freed, takes_deleted, takes_kept_shared }`; it stops at the first failure and asking again finishes the rest. `BinError` gains `PurgeFailed { message }` (the `Purged` fact is written and a file could not be deleted: run it again); `NotBinned` is also a purge of a recording that is active, and nothing changes then. `freed` is the bytes actually removed (take files and exports), so a second purge reports 0.
   - **The job slot and the bin lock.** A purge, an empty and the sweep hold the node's one slot as `Job::Delete` for as long as they run, so no import or render runs meanwhile; one refused because a job holds it (an import, a render, a restore of a purged recording, another purge) is `JobRunning`. They hold a second thing too, the **bin lock** (`Arc<Mutex<()>>`, taken with `try_lock`, never waited for), which the restore of a binned recording takes while it reads the state and writes `Restored` (item 12). A request that finds the lock taken is `JobRunning` too. Answers carry `PurgeTotals { freed, takes_deleted, takes_kept_shared }`, flattened into `Purged` and `BinEmptied` (the wire has the three fields as before); `takes_kept_shared` is the number of distinct takes of the recordings of the run that a recording outside the purged ones still holds, counted once at the end. `PurgeFailed { recording, done, message }` names the recording that failed and, for an empty, how many recordings it had purged before it. A request that finds a purge running is refused with the typed `ImportError::BinBusy` / `RenderError::BinBusy`.
   - **Who holds a take.** A take blob is deleted only when no recording outside the purged ones holds it. The holders are the owners the library names for the take (`TakeRow.recordings`) and the recordings whose parts list it, with the states of `list_all_recordings`; a binned or active recording holds, and so does an owner the node cannot place. A take two binned recordings share goes with the second of them (`EmptyBin` states each recording purged before it looks at its takes). Both blob extensions (`.flac`, `.wav`) are tried.
   - **Not deleted:** the covers, the take facts and import records (so a card import keeps skipping the recording), (the masters are **deleted** since slice D5: `cache/<recording uuid>.master.<key>.flac` goes with the exports, item 8). Masters under the old name are not the purge's: the sweep at start removes them. A symlink where a take file or an export should be is not a file of the store: it is left in place and its target is never touched.
   - **The sweep at start.** `mdma-usb` starts a thread of its own at the lowest priority that, holding the slot (`Job::Delete`) and the bin lock for each attempt only, frees the exports and the unshared take blobs of every recording stated `Purged`: what a crash half-way through a purge left. It never overlaps a restore or a purge, for they need the slot. It also deletes the blobs a **crashed restore** of a purged recording had recopied before it wrote `Restored` (the recording is still `Purged`); that is consistent, for such a restore is run again and copies them back (item 12). A library that is not up yet, or a job holding the slot, makes the sweep wait **holding neither the slot nor the lock** and ask again on a bounded backoff (1, 2, 4, 8 s, then every 15 s, for five minutes at most, on the injected clock of the `retry` component); a failure waiting cannot mend (a file that cannot be deleted) ends it with a warning, and so does the deadline: the next purge of the recording finishes the job. The same sweep is the one-time migration of slice D5: it deletes the masters under the old naming (the regular files of `cache/` named exactly `<64 lower-case hex>.flac`, nothing before the hex), whatever state their recording is in, for they are derived and re-renderable and the orphans of recordings purged earlier would never be reached otherwise. Exports, covers, takes, staging, hidden temporary files, symlinks and the per-recording masters never match. A file of this migration that cannot be deleted is a warning only, and the next start tries again.
6. **Restore covers both cases: one verb.** `RecordingsRequest::Restore { id }` is answered `Restored { id }` or a typed `BinRefused(BinError)`.
   - A *binned* recording is restored by writing `Restored`.
   - A *purged* one runs as an import job: it holds the job slot, re-imports the recording's takes from the attached card into the same id (the facts were never removed, so the import writes only what is missing), and is followed through the import status like any import. Without the card the answer is the typed `PurgedNeedsCard`: "its audio was purged; attach <device> and run restore again".
   - `BinError` is `NotFound`, `NotBinned` (a restore of a recording that is not in the bin), `JobRunning` (a job holds the slot: the purge and the restore of a purged recording; bin and the restore of a binned recording touch no bytes and never wait), `PurgedNeedsCard { id, device_name: Option<String> }` (the recorder's name from the recording's origin, absent from an older node) and `Library`. A restore is a decision first (a fact, a re-import from the card, or a refusal) which the recordings handlers carry out. Bin and restore read the recordings with the **binned list asked first**, so a library from before the bin fails the request before anything is written. A recording's state this node does not know (`unknown`, from a newer node) is shown and never acted on. Binning a recording that is binned or purged already succeeds and writes nothing.
   - There is no `--again`, no `StartReimportRecording`: the verb is `mdma recordings restore <id>`. (Slice D2 refused a purged restore with `PurgedNeedsCard` as a placeholder; D3 is item 12.)
7. **Requests fail closed (as in §8 and the amendments above).** `Bin` and `Restore` are variants of their own, so a node from before them cannot parse them and answers `SourceError::Unsupported("unparseable request: ...")`, and the CLI shows that as the failure; a delete is never read as another request and nothing is deleted. The same for the library: `ListBinnedRecordings` is a request of its own, so an old library never answers a bin view with the live recordings. `RecordingInfo` gains `state` (`active` (the default, left out of the JSON), `binned`, `purged`), absent from a node that does not fold it.
8. **Masters per recording (#172, slice D5).** A master is made per recording, `cache/<recording uuid>.master.<key>.flac`, so that purging one recording's exports and masters never touches another's (a master of the same parts is no longer shared between two recordings that hold the same takes). **Built (slice D5).** `TakeLayout::master` takes the recording's id; a render deletes the recording's other masters when it has made or found its master (one master per recording, as exports have one; #172 is fixed); purge deletes `cache/<recording uuid>.*`, masters included; and the sweep at start deletes the masters under the old name `cache/<master key>.flac` (item 5). The master key is unchanged, so only the file name differs: an old-named master is a cache miss, rendered again once. D4 and D5 ship in the same release, so a released purge deletes the audio for good, masters included.
9. **The rules for joins (§6.3).**
   - A recording that was joined into another (`JoinedInto`) cannot be binned on its own: it is a part of its target, and the answer names the target.
   - Binning the target hides the recordings joined into it with it: they are listed by neither list, and come back with it on restore.
   - Purging the target purges the recordings joined into it.
   - Unjoining a recording that is binned is refused: restore first.
10. **Not in scope: clearing the card.** Clearing a purged recording's WAVs from the card (§8.4) is unrelated to the bin and is not built here; neither a delete nor a purge touches a card.
11. **The CLI** (slice D2): `mdma recordings delete <id>` bins and says `Moved <title or date> to the bin; restore with `mdma recordings restore <id>``; `mdma recordings bin` lists the binned and purged recordings in the lines of `list` (a purged one is marked `(purged: audio gone)`; `--json` as `list`); `mdma recordings restore <id>`. The id is the start of the recording's id, resolved against the active and the binned recordings together, so an id from either list names it. Every hint repeats the `--node` the user gave. Purge and empty (D4) confirm as ADR-033 §7 does (`purge` without a flag, `empty` with `--yes`). **Built in D4:** `mdma recordings purge <id>` resolves the id as the others do (an active recording is refused before the node is asked, with the command that bins it) and says `Deleted the audio of <title> for good (freed 1.4 GB: 2 takes; 1 kept because other recordings use them)`; its help says plainly that the audio is deleted for good and cannot be undone, and in one clause that it can only come back if the original card still holds the files. `mdma recordings empty --yes` says the same for all of the bin; without `--yes` it is a usage error that says how many recordings (and about how much: the stored bytes of each distinct take of the binned recordings, less the takes an active recording holds) would be deleted and asks for `--yes`, and the node is not asked. With `--yes` the node is asked whenever the bin holds anything, a purged recording too, so that an empty finishes what a failed purge left; "nothing to delete" is said only for a bin with no recording. A purge of a recording that is purged already says `<title>'s audio was deleted already; freed N of what was left`. Every hint keeps `--node`.
12. **The import skips the bin, and a purged restore re-imports from the card** (slice D3).
    - **Skipping is reported.** `ImportProgress` and `ImportSummary` carry `skipped: [{first_part, recording, reason: binned | purged | unknown}]` (absent from an older node, read as none). The CLI lists each as `260314_0002.wav: in the bin; restore it with `mdma [--node N] recordings restore <id>``, or `purged; restore it with ... (its card must be attached)`; every hint keeps the `--node` the user gave. `--take` of a file in a skipped chain copies nothing and says the same. A copy that turns out to be a take a recording in the bin holds (the same WAV under another name, found by the dedup of §8.2) is not added to that recording either: the chain stops there and is reported as skipped.
    - **The planner knows two things more.** The recordings in the bin (`Hidden`: binned, purged, or a state this node does not know) and a *mode*: a normal import, or the restore of one purged recording. In restore mode that recording's chain is imported, and a part that has an import record whose **blob is missing** is `Recopy`: copied again from the card, one explicit action beside `Copy` (new) and `Known` (nothing to do). A normal import never recopies: a known take is known whether or not its blob is there. The importer finds the missing blobs by asking the take store for the file of each take the library states as stored.
    - **A restore of a purged recording is an import job** (`ImportSupervisor::restore`): it claims the job slot, is refused as `JobRunning` while an import or a render runs, selects the attached recorder's card by the recording's origin (another recorder's card is not it), and answers `ImportStatus` with the job running; `GetImportStatus` then follows it (`ImportProgress.restoring` and `ImportSummary.restoring` name the recording). It selects exactly that recording's parts: the chain with the recording as owner, cut to the parts the recording lists. A new continuation is not part of it, and a restore adds nothing to the recording.
    - **The order is the mirror of purge:** (1) copy, encode and verify each missing blob, into the very take the recording names (a copy that comes out as another take, say after a change of encoder, is refused for that part before any fact is written); (2) state the take facts (`recordings.take`, `recordings.imported`; the import record is stated again, as a set it gains the new time); (3) state `Restored` **last**, as the user, and only when every part is back with no failure and no conflict. A crash or a failed part before step 3 leaves the recording purged, its facts consistent (a stated take has its blob), and running the same restore again finishes the job: parts whose blob is back are known, only the rest is copied.
    - **A restore never lands after a purge (slice D4).** The restore of a *binned* recording reads the state and writes `Restored` while it holds the **bin lock** that a purge, an empty and the sweep hold for their whole run (item 5), so a restore that read `Binned` cannot write `Restored` after a purge wrote `Purged` and deleted the takes, which would leave an active recording with no audio. The invariant is that lock, taken with `try_lock`: a restore that finds it taken is refused as `JobRunning`, and a purge that finds a restore in progress likewise. It does not depend on requests being answered one at a time (the service loop does, today, but nothing relies on it). The restore does not take the job slot, so it still runs beside an import or a render. A restore that finds the recording purged by the time it holds the lock goes on as a purged restore (an import job).
    - **Typed refusals.** No card attached (or another recorder's): `BinError::PurgedNeedsCard { id, device_name }`, worded "the audio of the recording <id> was purged; attach <device> and run restore again". A card without every part: `ImportError::RestorePartsMissing { recording, missing: [file names] }`, found before anything is copied, so nothing is written and the recording stays purged: never a half restore. A restore that ends short of `Restored` (a part failed, the card changed): `ImportError::NotRestored { recording, causes }`. Both are new tags of `ImportError`, so a client from before them cannot read the status that carries one and fails to parse it, and never takes it for another error; an older node answers a purged restore with `PurgedNeedsCard` as in D2.
    - **A recording without blobs is not rendered.** The render (and so the export) resolves a recording's parts first and refuses one whose blob is not in the take store with `RenderError::PartNotReady { take, reason: "its file is not in the take store" }`, before it looks for an export made earlier: a cached file is never served for audio that is gone. Binned and purged recordings are not found by the render at all (`RecordingNotFound`).
    - **The CLI.** `mdma recordings restore <id>` on a binned recording is unchanged (one request, `Restored <title>; ...`). On a purged one it starts the job and follows it with the import's own live view (`follow`), saying `Restoring from DR-40X: 3 takes to copy back (...)`, and ends `Restored <title> (N takes copied)`. A failed restore says `Restore failed: ...` and `The recording is still purged; attach its card and run `mdma [--node N] recordings restore <id>` again`. The help leads with the bin and adds that a purged recording can only come back if the original card still holds every file: attach it and run restore.
    - **Refinements.** (a) A copy whose WAV the library holds a take of is looked up whether or not that take's blob exists: if a recording in the bin (other than the one being restored) holds the take, the chain is skipped *before* any encode (only the import record is stated); if the blob exists it is a duplicate as before; if it is gone the audio is stored again and the chain adopts the recording that holds the take, so a lost blob never mints a duplicate recording. (b) Only a part that is absent from the card **and** whose blob is gone is refused (`RestorePartsMissing`, naming a file that is on the card but unreadable with its read error); a part whose blob survived does not need the card. A recording whose parts the card holds as several chains is judged by its first chain (TODO #176, with join). (c) A part copied again must be the file that was imported (its WAV is the take's `encoded_from`) and must come out as the same take: otherwise it fails with "the encoder has changed since it was imported; this recording cannot be restored from the card". (d) A restore of a recording that is not purged is `ImportError::NotPurged`, not a restore failure. (e) `ImportError`, `BinError` and `SkipReason` read a tag they do not know as `Unknown` ("an error this mdma does not know; update it"), so a newer node's new error is shown and never mistaken for another.

## Why

- **One USB service** gives the device lifecycle one owner (identity, registry, mount state, eject). Roles stay composable components, and a build's capabilities follow from its components.
- **Recordings components free of USB code** keep "USB" as transport and "recordings" as domain, so a non-USB origin later is a project change, not a rewrite.
- **A marker as identity** is the only option that stays unique for recorder-formatted cards. It costs one write the user has already confirmed.
- **Registry as settings** keeps device configuration out of the permanent logs and replicas, while what happened on a device stays in facts.
- **One logical recording with N takes** keeps the originals as the single verified copy, makes metadata survive joins, and confines the 4 GB limit to explicit export formats.
- **FLAC takes** save about 25–40 % of the NVMe and can rebuild the WAV byte for byte (same proof as ADR-037).
- **HTTP Range for bytes** avoids JSON-encoding gigabytes through a 1 MiB cap and gives resumable downloads.
- **Measurements as facts and one gain function** make "normalized at playback and at export, method selectable" one rule. A new method or default never rewrites a fact, and a render key built from the computed gain shares renders between equivalent choices.

## Alternatives considered

- **A detection and registration service plus one service per role.** Rejected: mounts would be handed over by IPC, every role service would repeat the registry lookup, and two processes could race for one device.
- **A separate `mdma-recordings` service now, fed by mdma-usb.** Deferred: it splits recorder knowledge (chain grouping, clear eligibility) across a hand-off protocol with one origin today. The components are kept free of USB code so this can be done later.
- **One described source per role** (several sockets per process). Rejected: the registry and mount state are shared, and a device's role can change without changing which socket answers.
- **Identity by filesystem UUID** (ADR-019 §2 as written). Rejected: the DR-40X writes `0123-4567` to every card it formats.
- **Identity by USB serial.** Rejected: generic on the Alcor reader, and it names the reader, not the medium.
- **Identity by fingerprint** (label + UUID + size). Rejected as identity, because two cards from one recorder match. It stays the fallback only if the recorder rejects `/.mdma/` (open question 1).
- **Registrations as facts.** Rejected: device configuration of one node, with no library lifecycle and no use on replicas (ADR-019 §1).
- **Registering guest sticks.** Rejected: it writes to someone else's medium. Session bindings cover it.
- **Keeping the `mixes` layer name.** Rejected: a DJ mix is one kind of recording, and the rename is free before release.
- **Ingest inside mdma-library.** Rejected: hardware, multi-hour jobs and ffmpeg in the core service, and the layer would no longer be optional.
- **A join rewrites a concatenated file keyed by ContentHash.** Rejected: identity changes on every join, a 6 GB intermediate is created, and WAV's 4 GB limit leaks into storage.
- **Store the original WAVs.** Rejected: FLAC rebuilds them byte for byte.
- **A udev notifier.** Rejected for now: a shipped privileged hook, when the poll costs one directory read every 2 s.
- **Chunked bytes over NNG, or a local stream socket.** Rejected: JSON overhead and CPU on the Pi; a local socket doesn't reach the laptop.
- **Browser playback of parts as separate files.** Rejected: gaps, a JS seek bar, and 96/24 FLAC is too heavy for Wi-Fi.
- **WAV export silently becomes RF64.** Rejected: `--format` is honoured literally.
- **The bin as file location.** Rejected: a recording is facts plus shared blobs.
- **A stored gain per recording** (the earlier `RecordingGain` fact). Rejected: the method is chosen per use, so a stored gain would be wrong for every other method.
- **One listen proxy per normalize method.** Rejected: more renders and storage for a browser preview. The proxy follows the node default.
- **The node default in mdma-usb's private config only.** Rejected: mdma-audio must resolve it while mdma-usb is down.
- **A size cap on the render cache.** Rejected for now: 2 TB of NVMe. Time-based eviction of exports plus a free-space guard is enough.

## Amendment, 2026-12-20 (USB SSDs are media)

A disk is media when it is a whole disk behind a USB device and none of its parts is the machine's own. The kernel's `removable` flag no longer decides: USB SSD and HDD enclosures report `removable=0`, so the flag hid the SanDisk SSD PLUS that DJs use as a CDJ stick.

- **The system's disks are found by device number, never by name.** `removable_media::Roots` reads `/proc/self/mountinfo` (field 3, `major:minor`) and `/proc/swaps`. The numbers of the mounts at `/`, `/boot` and `/music`, and of swap, are looked up under `/sys/dev/block`, followed down through `slaves/` (device-mapper, md, LVM) to physical partitions, and from a partition to its disk. A USB disk whose own number or whose partitions' numbers are among them is never offered. A mount source (`/dev/root`, `/dev/mapper/x`, `/dev/disk/by-uuid/...`) says nothing; a major-0 mount (btrfs, overlay) is traced only by a `/dev/<kernel name>` source that is in sysfs.
- **It fails closed.** An unreadable mount table, no mount of `/`, or a system mount or swap that cannot be traced to a block device (an overlay root, a swap file, a network `/music`) is an error: no USB disk is offered, and admin refuses list, mount and power off, with the reason in the log. No `/proc/swaps` is no swap.
- **Limit:** only `/`, `/boot` and `/music` (and swap) name the system. A USB disk mounted elsewhere (`/var`, `/home`) is listed, shown as mounted by device number, and refused for mount and power off for as long as anything on it, or stacked on it, is mounted. It is not hidden.
- **"Mounted" is by device number too.** A device is mounted when any mount stands on it, directly or through a stacked device, whatever the mount's source says; `PowerOff` refuses a disk any of whose parts is.
- **Power off stops the drive.** Before the SCSI device is deleted, `1` is written to the disk driver's `manage_system_start_stop` (`manage_start_stop` on older kernels), so the detach spins a USB HDD down. USB SSDs and sticks ignore it. The file is checked to lie under the disk's own USB device, like the other two.
- `NotRemovableUsb` is now `NotUsbMedia` in both refusal enums.

## Consequences

- **New code:**
  - project `mdma-usb` and its srcpkg;
  - components `removable_media`, `usb_protocol`, `device_registry`, `recordings_protocol`, `recorder_import`, `recording_render`;
  - `Gain` in `playback_primitives`;
  - the admin mount API;
  - `lossless_encoder` generalised to WAV;
  - console Devices and Recordings sections, `/api/sources/{name}/...` routes and the §9.1 byte routes;
  - CLI `mdma usb …` and `mdma recordings …`, plus an HTTP download client.
- `mdma-usb` depends on `flac>=1.5`, `ffmpeg`, and pinned `mdma-acid` and `mdma-library`.
- P0 changes `LayerName` and `SourceDescription` on develop: gateway, console, bandcamp and CLI change and deploy together.
- Playback, mdma-audio, the library, the gateway and the console change together for `PlayRef` (§10).
- Every registered medium carries `/.mdma/device.json`.
- First import of the measured card: about 2 h of reads (about 1 h 07 min idle expected after 3b.4e; per part measured in 0.49.0 at about 99 s idle) and about 45–55 GB of NVMe.
- `lossless_encoder` depends on `library_ingestion` for tag facts, so mdma-usb pulls that crate in. Splitting out `tag_facts` is optional follow-up work.
- `/metadata/settings/normalize.json` is shared node configuration: mdma-usb writes it, and mdma-usb and mdma-audio read it.
- Playback gains a `PlaybackNormalize` setting, passed to mdma-audio with each preload.
- **Added 2026-12-03 (slice E6a):**
  - An older CLI cannot parse `ImportError::RenderRunning`: while a render runs, a `mdma recordings import` from an older CLI fails to read the node's refusal and shows a parse error instead of the reason. The node itself is right, and nothing is started.
  - `recordings_protocol` now depends on `audio_transcoder` (for `ExportFormat`) and `playback_primitives` (for `Normalize` and `Gain`), which pulls ffmpeg's wrapper and its metadata reader into every client of the protocol. The wire types (`ExportFormat` and what it holds, `Normalize`) could move to a small `export_format` component if a third consumer appears that wants them without the transcoder.
  - A new component, `background_priority`, holds the nice 19 and idle I/O calls for the import thread, the render thread and the ffmpeg child.

## Open questions

1. Measure that the DR-40X tolerates `/.mdma/` before U2 (records, plays back, does not complain or delete it on file operations), on stage2. Fallback: fingerprint identity for recorder profiles, refusing two attached media with one fingerprint.
2. Does the DR-40X write `bext` (BWF mode)? Measure in R1. It improves `RecordedAt` and chain detection.
3. Promotion into the owned library (deferred): proposed as a later one-way `PromotedTo(ContentHash)` fact (ADR-038 §4), with the render ingested through the inbox.
4. The proxy's format and bitrate (CBR MP3 320 proposed), and how long a re-render takes on the Pi.
5. How long a downloaded export is kept before eviction (7 days proposed).
6. The loudness method's defaults when chosen without values (−14 LUFS, −1 dBTP proposed), and whether `Normalize::None` is wanted.
7. The registry file's format and versioning; whether `RecorderProfile` stays a built-in closed list.
