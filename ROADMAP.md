# MDMA Roadmap

**Last updated:** December 27, 2026

> **Current focus (2026-12-27):** the console on utsikt (#262), alongside MDMA is the master (rekordbox in, grids and cues, CDJ out). The statuses of Library, Bandcamp and the playlist bin are not re-verified in this update.

## Where We Are {#where-we-are}

**Nodes:** provisioned by the beacon from SD onto NVMe; production (mdma-johlyroger) and stage2 are updated through the console's Updates page. One beta tester onboarded (2026-12-05/06; #192, #193, #194).

**Listening:** the web console is the home listening app (VISION, A Console for Listening), moving onto utsikt (ADR-068, #262).

**DJ library:** MDMA writes CDJ sticks (ADR-045) and imports rekordbox sticks on the node (ADR-057); the beat grid editor has slices 1–2 on develop (ADR-067, ADR-069).

**Recordings:** DR-40X takes are imported into Recordings (ADR-039); playing them on the node is decided, not built (ADR-065, #237).

---

## The Vision {#the-vision}

**A continuous hi-fi stream that brings people together through music.**

A single ordered queue feeds the stream. The node is a music player for the living room. For DJ work MDMA is the master of the DJ library and feeds the CDJs (VISION, MDMA Is the Master).

**How it is controlled:**
1. Now: the web console, a home listening app for casual listeners, dark by default. The focus is a music player: no DJ console for now, and no screen on the node; an optional HDMI screen may come later (VISION, A Console for Listening).
2. Next: the MDMA 101 remote as the main control; not built (Pico RP2040 with Embassy is the leading idea; ADR-023 Proposed). Design library and playback features as if it existed: a jog wheel and a small screen.
3. Later, optional: a MIDI controller (A&H K3) for manual mixing. The DJ vision stays, but the focus is the music player (Joakim, Ludwig 1344).

**For DJs:** the CDJ sticks come from MDMA and the end goal is a virtual CDJ on Pro DJ Link. Every round trip keeps grids, cues and keys; lossy stays lossy. What the user made is never purged by itself (VISION).

**Not now (VISION):** an MDMA node on a microcontroller, a pure-Rust replacement for NNG, several queues at a party.

**Architecture constraints (locked):**
- Two external NNG TCP ports: 5555 (API gateway, req/rep) + 5556 (event bus, pub/sub) — no per-service ports
- Message bus / pub/sub for unsolicited events (position, track change, queue)
- **stainless_facts is the only way to interact with facts.** Any new fact need = new capability in stainless_facts. Never parse or write JSONL manually.
- Virtual deck is the internal abstraction — the queue feeds it; users don't address decks directly yet
- Facts are immutable — "skip" means appending a skipped fact, not editing state
- `rubato` for resampling — it is the standard Rust high-quality resampler
- iFi max rate probed at startup — don't hardcode 192 kHz; fall back to 192 kHz if probing fails

---

## The console on utsikt {#console-utsikt}

The console's web UI moves onto utsikt in the slices of ADR-068 §7 (#262). The Settings pages, menus, the confirm dialog and the Bin are done; next is Up next with its rows as utsikt views (#274), then the track lists and the workbench, then plugin pages and the keymap (#243).

---

## MDMA is the master: the rekordbox exit {#master}

### 20. MDMA Is the Master: the Rekordbox Exit (was Priority 20)

**Why:** Joakim's flow is import into MDMA → export to rekordbox → analyse (key and beat grids) and edit there → rekordbox writes the USB → CDJ. With the rekordbox stick import (ADR-057) and the Pioneer stick export (ADR-045), MDMA becomes the master: everything on a rekordbox stick is collected into MDMA, edits happen in MDMA, and MDMA writes the final stick. Rekordbox shrinks to key analysis, then goes away. The end goal is no USB at all: the node serves chosen playlists to the CDJs (Priority 13, M8).

**Rules:**
- **Collect everything:** anything found on a stick, in the tracks and in the database, is eligible for import. Fields with no MDMA type become service-owned facts (ADR-035).
- **MDMA user edits win:** a later rekordbox import never replaces a user-edited grid, cue or metadata value; it reports "kept MDMA edit".
- **Musical time:** BPM is fixed point with 6 decimals (no floating point); cues are anchored to beats, so they move with the grid.

**The flow and where each step stands:**

| Step | Today | Needed |
|---|---|---|
| 1. Import into MDMA (file, Bandcamp, Beatport, USB) | Works | — |
| 2. Export the unanalysed tracks to rekordbox | `mdma rekordbox export` by playlist or stdin; nothing selects "no beat grid" | `--unanalysed` and a "no beat grid" filter |
| 3. Analyse in rekordbox (key, beat grid) | rekordbox | Beat grids: M7. Key: rekordbox until MDMA has key detection |
| 4. rekordbox writes a USB | rekordbox | Shrinks with M7 |
| 5. Put the USB into MDMA | Laptop CLI: grids, BPM, key, cues, energy, playlists for tracks the library has | Node Drives card collecting everything (metadata, My Tags, every key notation); audio only for tracks not in the library |
| 6. Make adjustments | Energy, marks, playlists; metadata, grids and cues not editable | Metadata edits (single and bulk), full-width waveform editor for grids and beat-anchored cues |
| 7. Make the final USB from MDMA | Laptop CLI (`mdma cdj stick`) | Node "Make CDJ stick" (ADR-045 B1-Pi); players' history kept; a rekordbox stick can be converted |
| 8. No USB | — | Virtual CDJ (Priority 13, M8), once the roundtrip is solid |

Its parts follow as Rekordbox in and out, Grids, cues and waveforms, Edit metadata, and Out to the CDJs.

**Not in this priority:** the tempo-map grid fact (the variable-tempo half of #205, decided from the stick import's count of variable-tempo tracks), key detection, playlist folders on the stick, `mdma cdj stick --append`, OneLibrary, writing edited metadata back into audio files.

---

## Rekordbox in and out: stick import and XML {#rekordbox}

Everything on a rekordbox stick comes into MDMA, quickly, honestly reported and resolved track by track; the XML export hands unanalysed tracks to rekordbox until MDMA's own analysis lands.

### M1 — Put the rekordbox USB into MDMA, collect everything, metadata first (steps 2 and 5)

- One rekordbox source and `GridMethod` on the beat grid (ADR-057 amendment)
- Structured import report; `# missing:` lines in playlists
- Every key notation rekordbox can be set to (classic sharps and flats, alphanumeric) parses to MDMA's key; a key that does not parse is named in the report
- `mdma rekordbox export --unanalysed` (only tracks with no beat grid) and a "no beat grid" filter in search and the console
- Node import for tracks the library has: usb protocol, mdma-usb rekordbox job, Drives page card with selectable playlists, orphaned tracks and kinds (playlists, cues, energy, metadata, audio)
- Metadata kind: every pdb and track field (title, artists, album, genre, label, year, comment, colour, rating as energy, …), reviewed old → new; rekordbox's five My Tag categories and other unmapped fields as service-owned facts (ADR-035, ADR-052 `Service` variant)
- Audio kind: on by default only when the stick has tracks the library lacks; it only brings in those tracks
- Console Rekordbox page describes the stick flow first
- Done when: `--unanalysed` export → rekordbox → stick → node import resolves every track and brings in rekordbox's keys, grids, cues, My Tags and an artist changed in rekordbox, with no audio copied; importing an MDMA-written stick writes 0 facts

### M5 — Audio from a rekordbox stick, for new nodes

- Typed ingest refusals; per-track async import engine with inbox copy on the node
- CLI audio upload last, if wanted

---

### 12. Rekordbox Sync

> **Status 2026-12-10: maintenance only.** XML export and XML import are built. The XML import keeps working and gets bug fixes, but no new features: the rekordbox stick import (ADR-057, Priority 20) is the way in. The XML export stays as the way to hand unanalysed tracks to rekordbox (`--unanalysed`, Priority 20 M1) until MDMA's own analysis lands (M7).

**Why:** Bridge MDMA and Rekordbox for club/CDJ preparation. Two phases.

**Interface:** Rekordbox XML format (official, stable). Not the encrypted SQLite DB.

**Identity mapping:** `PioneerMapping` fact (ContentHash ↔ TrackID + file path).
Persisted via stainless_facts. Created on first export, maintained across syncs.
Named `PioneerMapping` (not Rekordbox-specific) because it maps to the Pioneer
ecosystem broadly — shared with Priority 13 (Virtual CDJ).

**Phase A — MDMA to Rekordbox (export):**
- `mdma rekordbox export --playlist <name> --output <path>` on laptop
- Pulls tracks from Pi, converts FLAC to AIFF locally (metadata + album art support)
- Generates Rekordbox XML with file paths, BPM, key, artist, title
- Records identity mapping as facts for future syncs
- User imports XML in Rekordbox

**Phase B — Rekordbox to MDMA (import):**
- `mdma rekordbox import <rekordbox.xml>`
- Matches tracks via identity mapping facts (falls back to metadata matching)
- Imports playlists into MDMA playlist system
- Imports/updates metadata: tags, rating, comments

**Prerequisites:** First-class playlists are done. Tags/rating facts come from Priority 15 — User Enrichment Facts (required before Phase B import).

**Conversion runs on the laptop, not the Pi.**

**Shared infrastructure:** The FLAC-to-AIFF transcoding pipeline and ContentHash-to-TrackID
identity mapping are also used by Priority 13 (Virtual CDJ). Factor these into reusable
components when implementing.

---

## Grids, cues and waveforms {#grid-editor}

Beat grids and cues at rekordbox precision, edited in MDMA's full-width editor, and later analysed without rekordbox.

### M2 — Musical time (ADR-059)

- BPM as a fixed-point integer with 6 decimals (micro-BPM); no floating point in the model or on the wire; existing hundredths facts read unchanged
- Cue positions anchored to beats (beat index plus offset, ms derived from the grid); a grid change moves the cues; tracks without a grid keep ms
- The view resolves cue positions; imports do not convert them (ADR-059). Exports resolve through the shown grid and round at their format's limit (PQTZ hundredths, ms cues); the MDMA-stick roundtrip still writes 0 facts
- Lands before editing and analysis write grids or cues

### M4 — Waveforms and the beatgrid editor (ADR-054, amended)

- Overview waveform with cues and skip points (beat-jump targets), no bar lines (W1a–W6)
- Beatgrid editor: full screen width, scrollable and zoomable (W7); edits the grid (downbeat, micro-BPM; `GridMethod::User`) and beat-anchored cues

### M7 — Beat grids without rekordbox

- Measure aubio BPM and first beat against the rekordbox grids already in the library before building on it
- Node analysis writes BPM and grid as `GridMethod::Analysis`; never replaces a rekordbox or user grid
- Key stays rekordbox's (through the stick import) until key detection is decided
- Done when: a new track's beat grid goes import → analysis → review in the editor → final USB without rekordbox

### M9 — Track structure and set roles (ADR-061)

- Declare the track's structure in the editor: sections (intro, verse, drop[n], outro, …) anchored on beats
- Set roles per track (opener, banger, cooldown, ramp-up, keep pace, …; vocabulary provisional, Joakim confirms); rekordbox My Tags collected in M1 are a source
- Per-DJ rules place hot cues from the structure (for example 16 beats before each drop); manual cues always win; generated cues are a projection, not stored facts

### Audio Analysis (sub-priority of 15)

Once ACID exists as a service, analysis becomes a fact producer that writes through ACID:

- **BPM and Key Detection** — analyze audio, write `Bpm`, `Key` facts via ACID
  - *2026-12-10:* BPM and beat grid analysis (aubio) is Priority 20 M7, measured against rekordbox grids first, on micro-BPM precision (M2). Key comes from rekordbox analysis through the stick import until key detection is decided; file tags are the fallback.
- **ReplayGain** — loudness normalization facts
- **Audio Fingerprinting** — Chromaprint fingerprints for near-duplicate detection

These are separate binaries or services that talk to ACID. They do NOT touch the
fact stream directly.

---

## Edit metadata in MDMA {#metadata}

Metadata and enrichment are edited in MDMA, single and bulk, as user facts that win over imports.

### M3 — Edit metadata in MDMA (ADR-058)

- Single-track metadata edit in the console and the CLI, written as user facts
- Bulk edits on marked or selected tracks: change a field on N tracks, delete N tracks to the bin (ADR-055)
- CLI commands take items from arguments or stdin through one hicli abstraction (johlrogge/hicli#50, "Reusable items from args or stdin input")
- One precedence rule: user edits > rekordbox import > upload retags (ADR-046 S3b) > file tags at ingest (ADR-052)

### User Enrichment Facts

User-authored metadata written as facts through ACID:
- `Rating`, `Energy`, `Tag`, `Comment` for tracks
- `CuePoint`, `LoopRegion` for DJ performance data
- Written via CLI and web UI
- Prerequisite for Rekordbox round-trip sync (Priority 12 Phase B)
- *2026-12-10:* Metadata editing (single and bulk) is Priority 20 M3 (ADR-058). Cue points become beat-anchored (M2, ADR-059) and are edited in the waveform editor (M4); track structure and set roles are M9 (ADR-061).

---

## Out to the CDJs: sticks and the virtual CDJ {#cdj}

The final stick comes from the node, then no stick at all: the node serves playlists to the CDJs on Pro DJ Link.

### M6 — Final USB from MDMA, on the node (step 7)

- Read the players' history back before any replace (ADR-045 Phase C)
- Node "Make CDJ stick" (ADR-045 B1-Pi)
- "Make this an MDMA CDJ stick": a confirmed conversion of a rekordbox stick that offers the import first (ADR-045 and ADR-057 amendments)

### M8 — Virtual CDJ: no USB (Priority 13)

- Gate, not a date: on stage2, stick import → edits in MDMA → node stick export → import of that stick writes 0 facts (grids, cues, metadata, My Tags, energy), and the CDJ plays the stick
- Hardware spike on the CDJ-2000/NXS: a player browses and loads from the node (announce on Pro DJ Link; serve the M6 export build over NFS and/or dbserver; reuse `prodj`)
- ADR-060 after the spike; slices planned from it

---

### 13. Virtual CDJ (Network Media Server for Physical CDJs)

> **Status 2026-12-10: the end goal, scheduled as Priority 20 M8.** "When I can serve select playlists from MDMA as a virtual CDJ I can skip USBs entirely." Today a CDJ plays MDMA's library from a USB stick written without rekordbox (ADR-045, `components/pioneer_export`, `mdma cdj stick`; waveforms and artwork included). The node-side export build (Priority 20 M6) is what a virtual CDJ would serve. M8 starts when the data roundtrip is solid (stick import → edit → export → import writes 0 facts), not on a date, with a spike on the CDJ-2000/NXS and then an ADR (ADR-060) choosing NFS, dbserver or both. Nothing below is proven on hardware.

**Why:** Eliminate USB sticks entirely. MDMA serves its library directly to physical CDJs
on the local network. The CDJ browses and plays tracks as if a USB stick were inserted.

**Target hardware:** CDJ-900 (confirmed on local network). CDJ-2000/3000 also supported.

**How it works:** CDJs can mount NFS shares and treat them as media sources. MDMA generates
the Pioneer directory structure (PDB database + ANLZ analysis files) on `/cdj-export` and
serves it via NFSv3. The CDJ sees the NFS share as equivalent to a USB stick.

**Phase A — Static NFS Export (MVP):**
- `pioneer_export` component: generates `PIONEER/` directory structure from MDMA library
  - PDB database: tracks, artists, albums, playlists (via `rekordcrate` crate)
  - ANLZ files: beatgrid, basic waveform data (from BPM/key facts)
  - Tracks without BPM/key facts will need Priority 15 Phase A (audio analysis) for accurate beatgrids
  - Audio files: AIFF transcoded from FLAC (reuses Rekordbox Sync transcoding pipeline)
- Generates to `/cdj-export` on MDMA-909 (secondary NVMe, already provisioned)
- NFS export already configured in provisioning (NFSv3, read-only, LAN only)
- CLI: `mdma cdj export` — full library export, `mdma cdj export --playlist <name>`
- Incremental: only transcode/regenerate changed tracks

**Phase B — Reactive Export:**
- Subscribe to library change events (new tracks, metadata updates)
- Automatically regenerate affected PDB entries and ANLZ files
- Background AIFF transcoding on ingest (Pi has the CPU headroom)

**Phase C — Pro DJ Link Participation (stretch):**
- MDMA announces itself on the Pro DJ Link network (port 50000)
- Responds to DeviceSQL queries from CDJs (port 12523/1051)
- Serves track data and metadata on demand
- Foundation exists in `prodj` research project (packet parsing, player registry)
- Reference: https://djl-analysis.deepsymmetry.org/djl-analysis/packets.html

**Shared with Priority 12:**
- `pioneer_export` component (PDB/ANLZ generation)
- FLAC-to-AIFF transcoding pipeline
- ContentHash ↔ Pioneer TrackID identity mapping facts

**Prerequisites:** Priority 12 Phase A (transcoding pipeline, identity mapping).

**Hardware:** MDMA-909 variant with secondary NVMe (`/cdj-export` partition).

**Key crate:** `rekordcrate` (PDB/ANLZ read/write, Rust, available on crates.io).

---

## Beta: onboarding and the beacon {#onboarding}

Flash, boot, provision through the web UI, recover without losing the library.

The following must work reliably before inviting beta testers onto the system.

### Getting Started (Onboarding)

The ideal golden path for setting up a new MDMA node:

1. Flash the MDMA ISO to an SD card
2. Insert SD card into the Raspberry Pi and boot
3. Browse to `welcome-to-mdma.local` and provision through the web UI
4. All services start automatically on the NVMe

The ISO contains a minimal Void Linux image with the beacon service pre-installed
and running. No SSH, no scripts, no manual intervention — just flash, boot, and
provision.

**Current workaround:** We have been unable to produce a working bootable ISO with
the beacon pre-installed. Until that is solved, onboarding uses a bootstrap script:

1. Start with a Raspberry Pi running Void Linux from SD card
2. SSH in and run the bootstrap script — it installs the beacon via XBPS
3. Browse to `welcome-to-mdma.local` and provision through the web UI

The workaround adds friction (SSH access, running a script) that we want to eliminate
before beta.

**Network:** Provisioning needs an ethernet cable once. Wifi can be configured during
provisioning (optional SSID, passphrase and country code on the beacon form, #41), after
which the unit runs on wifi when ethernet is unplugged. If the beacon finds no ethernet
link it reuses the installed system's wifi (#72); provisioning over wifi works but is
discouraged. The NVMe dropout when the radio transmits (#69) is fixed by PCIe Gen1 (stage5 writes `dtparam=pciex1_gen=1`); its hardware cause continues in #255. See ADR-008.

### Recovery

If the system becomes unbootable or needs to be reprovisioned:

1. Edit `cmdline.txt` on the SD card to boot back into beacon mode
2. Browse to `welcome-to-mdma.local` and re-provision through the web UI
3. Re-provisioning will NOT overwrite existing partitions
4. Music and metadata are preserved on the NVMe

This gives users a safe path back without losing their library.

Broken wifi (wrong passphrase, moved router) is fixed the same way: plug in ethernet and
reprovision with the beacon (#41). Update: on wifi-only units the beacon now reuses the
installed system's wifi when there is no ethernet link, so recovery works without a cable
(#72, ADR-008 amendment).

### Validation: Full Reinstall from SD Card

Deferred until time permits. Not blocking current work, but must happen before more beta testers are invited.

**Constraint:** `/music` must survive. The NVMe partition layout keeps `/music` on its
own partition (`/dev/nvme0n1p4`), so reinstalling root does not touch it. Verify this
holds before wiping anything.

**What to test:**
- Fresh SD card boot → beacon → provision NVMe → all services start automatically
- `/music` and `/metadata` intact after reinstall
- `mdma search` works immediately against the existing library
- Bandcamp sync resumes without re-downloading
- Bandcamp cookies + username configured correctly

This should happen before more beta testers are invited.

---

## Beta: security {#security}

A node on a home LAN whose console has no login: whatever grants access is approved by an existing key holder, and services run without root.

---

## Updates and packages {#updates}

Nodes are updated only through the console's Updates page (RELEASING.md step 10). An update either finishes or says how to finish it; plugins install, update and uninstall cleanly; an upgrade doesn't grow with the library.

---

## Reliability: the node stays up and reachable {#reliability}

No hangs, renames or spurious shutdowns; IPC recovers from restarts; faults are reported by their cause.

---

## Listening at home {#listening}

The console as a home listening app: the library is live, speakers are honest about what is connected, playback positions and art are right, and actions on many tracks are quick.

---

## Recordings {#recordings}

Takes from the DR-40X, and later straight from an interface, land in Recordings, play on the node and can join the library as tracks. The user's work is never purged by itself (VISION; ADR-039, ADR-064, ADR-065).

---

## Library and facts {#library}

The library's facts, identity and lifecycle: ACID, duplicates, bins, covers and purging.

### 15. ACID — The Fact Store Service

> **Phase A complete as of v0.16.0.** ACID is running as a standalone service and is the
> sole reader and writer for `facts.jsonl`. The library holds no direct file handles to
> the fact stream. ADR-001 is Accepted. Phases B–D remain.

**Why:** Every service that produces or consumes facts currently does so through the
library service, which both owns the fact stream AND implements music-domain logic.
ACID separates these concerns: it is the single process that owns and protects the
fact stream. There can be only one.

**What it is:** A standalone service (`mdma-acid`) inspired by Datomic's index model.
ACID is the sole writer to the fact stream. All other services interact with facts
exclusively via nng IPC. Nobody touches the fact stream file directly.

**Core responsibilities:**
- **Append** — accept facts from producers (bandcamp, analyzer, CLI), validate
  timestamp ordering, write atomically
- **Index** — maintain Datomic-style EAVT indexes in memory for fast queries
- **Query** — execute queries over the indexes, return matching facts/entities
- **Subscribe** — filter and stream facts to clients that want to build local
  projections (e.g., library builds its search index from the fact stream)
- **Derived facts** — in the future, ACID can compute and write derived facts
  (e.g., duplicate detection, missing-metadata flags)

**Architecture:**

```
Producers (bandcamp, analyzer, CLI)
    │
    ▼  nng req/rep
┌──────────┐
│   ACID   │──▶ Fact Stream (JSONL) — ACID is sole writer
│  Service │
│          │──▶ EAVT Indexes (in-memory)
└──────────┘
    │
    ▼  nng pub/sub (filtered)
Consumers (library, playback, future clients)
    build local projections from fact stream
```

**Fact value types:** ACID is generic over `V: Serialize + DeserializeOwned`. It does
not know about `MusicValue`. Domain-specific value enums live in their respective
crates. ACID needs only a type discriminant string (for indexing) and the serialized
form (for storage/queries).

**Phases:**

**~~Phase A — Extract and Stand Alone~~ — COMPLETE (v0.16.0):**
- `mdma-acid` runs as a standalone service with nng IPC socket
- All fact writes and reads go through ACID — library holds no direct file access
- `RetractFacts`, `ReadEntity`, `RetractOk`, `EntityFacts` protocol operations added
- `IndexedTrackInfo` carries `item_id`; `event_cursor` enables incremental reads
- ADR-001 accepted: `facts.jsonl` is opened by exactly one process

**Phase B — EAVT Indexes and Queries:**
- Implement Datomic-style Entity-Attribute-Value-Time indexes
- Query protocol: find entities by attribute, value ranges, time ranges
- Library delegates fact queries to ACID instead of maintaining its own indexes

**Phase C — Filtered Subscriptions:**
- Clients subscribe with filters (e.g., "only BPM facts", "only new entities")
- ACID pushes matching facts as they arrive
- Enables future services to react to new facts without polling

**Phase D — Derived Facts:**
- ACID computes derived facts from existing data (dedup detection, completeness flags)
- Written back to the stream like any other fact
- Opens the door for analysis services that enrich the stream

**Prerequisites:** None for Phase A — it's an extraction of existing code.

**Service entry:** `mdma-acid` runs as a runit service, owns `ipc:///run/mdma/acid.sock`.

---

### 16. Tiered Track Identity and Duplicate Merge (#55)

**Why:** The same audio can exist as several tracks (retag, re-download, prerelease → full release), splitting play history and making playlist import ambiguous.

- Tier 1 AudioHash v1 (ADR-010), tier 1b PcmHash v1 (ADR-012): explicit backfill
- Merge rules (ADR-013): latest wins per attribute, newest blob kept, auto-merge only within the same ItemId, cross-release duplicates listed for confirmation
- `mdma library dedup` scan + `--apply`; self-healing merge at ingest
- AddedAt projection becomes latest-wins
- Bandcamp hardening: no silent re-download on failed retract or unreachable library

---

### 18. Playlist Bin (ADR-033)

**Why:** Deleting a playlist unlinks the file for good, so a mis-click or a stale `rm` loses comments, short IDs and order.

- Every delete moves the file to `playlists/.bin/<name>.<unix-ms>.plist`; bytes untouched; only Purge and Empty bin unlink
- Restore (optionally `as` a new name; a clash is a 409, the user types the name); Bandcamp link inactive while binned
- Console: delete with Undo toast, Bin section with Restore/Purge; CLI `mdma playlist bin ls|restore|purge|empty`
- Phases: 0 ADR, 1 protocol and `BinId`, 2 library service and stub contract suite, 3 gateway and console routes, 4 console UI, 5 CLI, 6 stage2 (deploy gateway, library, console together)

---

### 19. Service-owned Facts on Library Subjects (ADR-035) — planned

**Why:** An interim fix prunes orphan Bandcamp links on read; the lasting design gives a link the life of its playlist.

- Service-owned facts on library subjects: Bandcamp links as playlist facts, playlist-life id
- Replaces the interim orphan pruning from ADR-032/033 amendments 2026-11-19

---

## Bandcamp {#bandcamp}

Bandcamp purchases and playlists sync without losing local edits or stalling the node.

### 17. Three-way Bandcamp Playlist Sync (ADR-032)

**Why:** The Bandcamp import drops unmatched items and replaces the playlist whole, so local edits are lost and later Bandcamp changes cannot be pulled in safely.

- One-way three-way merge (base = last synced, theirs = Bandcamp now, ours = local); local changes win; MDMA never writes to Bandcamp
- Sync only from a console Sync button; "Bandcamp" link badge; unmatched items shown as pending
- Phases: 0 ADR, 1 `sequence_merge`, 2 `playlist_edit::ops_between`, 3 mdma-bandcamp link/sync requests, 4 console routes and UI, 5 stage2 hardware test

---

## The command line {#cli}

The `mdma` CLI on the laptop and the node: a clear command tree, packaged and current.

---

## Post-Beta: Party Modes (placeholder — needs design discussion) {#post-beta-party-modes}

See `documents/vision/The_Art_of_Shared_Listening_-_Party_Modes_Marketing_Copy.md` for initial thinking.

Two listening modes are envisioned:
- **Gathered Experience** — curated, pre-collected music for retreats and celebrations
- **Living Room** — spontaneous sharing, guests add songs in real-time

Party modes introduce temporary music collections and ephemeral downloads (e.g., via
yt-dlp from YouTube Music, SoundCloud) where tracks are not permanently added to the
main music collection.

Details on mode design, USPs, guest access model, contributor attribution, ambient
display, gapless/crossfade, and temporary collection lifecycle to be discussed before
scoping work.

**Prerequisites:** Gapless playback, guest-scoped web UI, temporary collection support.

---

## What to Defer {#what-to-defer}

- Manual DJ mixing (MIDI, an A&H K3) — an option, after the music player; the focus is the music player (Ludwig 1344)
- The MDMA 101 remote — the main control to be (VISION); not scheduled. Design features as if it existed.
- Gapless playback — desirable, becomes prerequisite for post-beta Party Modes. Not blocking current work.
- Several queues at a party, an MDMA node on a microcontroller, a pure-Rust replacement for NNG — VISION, Not Now.
- Virtual CDJ — in Out to the CDJs, gated on a solid data roundtrip; it starts with a hardware spike.
- Automatic updates — a node updates when the user presses Update all on the Updates page.
- Audio fingerprinting / near-duplicate detection — useful but not blocking any current milestone; under Audio Analysis in Grids, cues and waveforms
- User enrichment facts — energy is built; metadata editing, beat-anchored cues, track structure and roles are scheduled in Grids, cues and waveforms and Edit metadata
- New features for the rekordbox XML import — maintenance only; the stick import replaces it (Priority 20)
- CLI audio upload for the rekordbox stick import — the node path comes first; most imports are metadata-only
- Tempo-map grid fact (the variable-tempo half of #205) — decide from the count of variable-tempo tracks the stick import reports; the precision half is Priority 20 M2
- Key detection — rekordbox's key analysis comes in through the stick import meanwhile
- OneLibrary, playlist folders on the stick, `mdma cdj stick --append`
- Writing edited metadata back into audio files — edits are facts

---

## Active Service Architecture {#active-service-architecture}

```
stainless_facts    = Generic fact stream operations (crate, mandatory access layer)
music_facts        = Types only (MusicValue, FactSource, ContentHash, newtypes)
mdma-gateway       = API gateway: single TCP port, routes to all services
mdma-library       = Library service with nng IPC interface
mdma-playback      = Audio playback service (Symphonia + PipeWire + rubato)
mdma-bandcamp      = Bandcamp download service (source_protocol)
mdma-console       = HTTP frontend (web UI player)
mdma-cli           = CLI frontend (gateway-aware, dual-mode dispatch)
mdma-tui           = TUI client (ratatui, v0.2.0)
mdma-acid          = Fact store service — sole owner of the fact stream (Priority 15)
beacon             = Provisioning and service discovery

source_protocol    = Unified request/response for music sources
gateway_protocol   = Envelope types (library + playback + source)
gateway_client     = NNG client for the gateway
event_protocol     = Pub/sub event types + topic-prefixed wire format
```

**Storage layout:**
```
/music/
    inbox/              # Drop files here (watched by mdma-library)
    downloads/          # Staging area for in-progress downloads
    blobs/              # Content-addressed storage
        a1/
            b2c3d4...sha256.flac

/metadata/
    facts.jsonl         # Main fact stream (source of truth)

/var/lib/mdma-bandcamp/
    cookies.txt         # Bandcamp session cookies (Netscape format)
    bandcamp.cache      # Track-oriented download cache
```

---

## Development Workflow {#development-workflow}

Work goes through `just` recipes (`just --list`). Commands, profiles and deploy rules are in CLAUDE.md, hosts and procedures in `docs/runbook.md`, releases in `RELEASING.md`. `MDMA_NODE` defaults to `mdma-stage2.local` and the CLI derives the gateway from it. Production is updated only through the console's Updates page.

---

## Strategic Principles {#strategic-principles}

- **Deploy First:** Code runs on live hardware within minutes of being written
- **stainless_facts is the access layer:** Never parse or write JSONL directly
- **Facts are immutable:** Append new facts, never mutate existing ones
- **Type-driven safety:** Rust's type system prevents illegal states
- **Void-first:** Never build on the Pi; cross-compile from dev machine
- **Minimal complexity:** The right amount of abstraction is the minimum needed now

---

## Completed Priorities {#completed-priorities}

### ~~1. Hi-Res Resampler~~ — COMPLETE

`rubato` resampler integrated. PipeWire stream fixed at 192 kHz. All sources upsampled at load time. iFi DAC indicator confirms 192 kHz output.

---

### ~~2. Queue + Search + CLI Polish~~ — COMPLETE

**Queue: COMPLETE**

- In-memory queue with `ContentHash` as the track identifier (not paths)
- Commands: `queue append`, `queue next`, `queue list`, `queue clear`, `queue remove`, `queue replace`, `queue edit`
- Auto-advances when a track finishes
- `queue replace`: atomic swap of entire queue from stdin — enables shuffle, re-sort, playlist load
- `queue edit`: opens queue in `$EDITOR` using shared playlist format, applies changes via `queue replace`
- **Persistent queue**: saved to `queue.json` on every mutation, restored on service restart
- `ContentHash` moved to `playback_primitives` — available across all services without circular deps

**Search: COMPLETE**

- New `library_search` crate: composable `TrackQuery` with implicit AND semantics
- `StringQuery`: Contains (all-words), Initialism (CamelCase + all-caps like `CBL`), Regex
- `NumericQuery`: Exact, Range (`124..132`), Tolerance (`128+-4`)
- `DurationQuery`: Exact, AtLeast, AtMost, Range, WithPrecision (named-unit bucket)
- `KeyQuery`: Camelot-based exact and tolerance (traditional notation → Camelot at parse time)
- CLI: `mdma search [QUERY] [--artist] [--title] [--album] [--label] [--genre] [--bpm] [--key] [--duration] [--year] [--source]`
- CLI: `mdma search fact-values-for <FACT_TYPE>` — discover all values for any fact type
- **Stdin intersection filter**: piped hashes narrow search results — enables playlist viewing and chain filtering
- **dmenu workflow operational:** `mdma search --artist "CBL" | dmenu | mdma queue append`
- Deployed and verified on real hardware against 339-track library

**Pipe Composition: COMPLETE**

- `mdma sort <field> <-a|-d>`: reads hashes from stdin, sorts by bpm/title/artist/album/duration
- Multi-key sort via chaining: `mdma sort title -a | mdma sort artist -a`
- Unified playlist format: lines starting with 8-12 hex chars are track entries; comments/blanks ignored
- All commands output same format — directly saveable as `.plist` and composable with dmenu/grep/shuf
- `queue remove` resolves short hashes to canonical sha256 before sending to service

**CLI Output: COMPLETE**

- Colored tabular output using `corsett` (column sizing) + `colored` (ANSI colors)
- Hash: dim gray, Artist: green, Title: bold, Duration: dim gray
- TTY-aware: colored table in terminal, canonical `hash  Artist - Title  [duration]` when piped
- Queue list: dim position numbers, same column layout as search
- Column shortening with right-ellipsis (…) via corsett's `RightEllipsis<FreeText>` algorithm

---

### ~~3a. Single API Gateway + Packaging~~ — COMPLETE

**Deployed and verified end-to-end on Pi — Feb 22, 2026.**

Gateway routes all traffic through `tcp://0.0.0.0:5555`. Library and playback are IPC-only (no `--tcp` flags). Only ports exposed: 5555 (gateway) and 80 (console).

```
External clients (laptop CLI)
       |
       ▼
┌─────────────────┐
│  mdma-gateway   │  tcp://0.0.0.0:5555
│  (router/proxy) │
└────────┬────────┘
         │ local IPC
    ┌────┴──────────────────────────┐
    │         │                    │
    ▼         ▼                    ▼
mdma-library  mdma-playback  /run/mdma/sources/*.sock
(ipc fixed)   (ipc fixed)   (auto-discovered)
```

**void-packages as single source of truth:**
- Every package has a srcpkg: `void-packages/srcpkgs/<name>/` holds `template` (depends, short_desc, conf_files, revision), `INSTALL`/`REMOVE`, `files/<d>/` runit service dirs and a `files/rootfs/` overlay. Only the binary and the version (Cargo.toml) come from elsewhere
- `scripts/package/create-service-package.sh --srcpkg` assembles the package from the srcpkg; the `create-*-package.sh` wrappers only name the srcpkg and binary; `scripts/ci/verify-packages.sh` (`just pkg-verify`) checks built packages against it in CI
- CLI: `LibraryBackend` + `PlaybackBackend` enums dispatch via gateway or direct IPC
- `MDMA_NODE` is the only env var needed from laptop; the CLI derives the gateway address automatically
- Provisioning (stage5) installs and enables all 6 services

---

### ~~3b. Codebase Cleanup~~ — COMPLETE (Feb 22, 2026)

- All clippy warnings resolved across workspace (was ~33, now 0)
- 6 dead crates removed: `bandcamp_ipc_protocol`, `bandcamp_ipc_client`,
  `media_downloader`, `audio_fingerprint`, `download_cli`, `media_ctl`
- `mdma-console` migrated from `bandcamp_ipc_client` to `gateway_client`
- Beacon: legacy `ActionLegacy` trait + unused error variants removed
- Agent workflow: code-minion + commit agent + architect review loop

---

### ~~4. Pub/Sub Events + Play History Facts~~ — COMPLETE (Feb 22, 2026)

**Pub/sub events:**
- `event_protocol` crate: `PlaybackEvent` enum (TrackStarted, TrackEnded, TrackStopped, QueueChanged)
- Topic-prefixed wire format: `{topic}\0{json}` for nng Pub/Sub filtering
- Playback server publishes events via Pub0 at all state transitions
- Gateway bridges IPC events to TCP port 5556 (raw byte passthrough)
- CLI: `mdma subscribe` with rich formatting (resolves artist/title from library for TrackStarted)

**Play history facts:**
- `Played(DateTime)` and `Skipped(DateTime)` variants in `MusicValue`
- Playback writes `Played` fact on natural track end, `Skipped` on manual stop
- Uses existing `stainless_facts` infrastructure
- Enables: play count queries, `--never-played`, `--recently-played`

**Deployed and smoke tested (6/6 pass) on Pi.**

---

### ~~5. Polybar Widget~~ — COMPLETE (Feb 23, 2026)

First external pub/sub consumer. Proves the event model works from a separate process.

- Shell script (`scripts/polybar/mdma-now-playing.sh`) subscribes via `mdma subscribe` pipe mode
- Parses JSON events with `jq`, resolves hashes to `Artist - Title` via `mdma search`
- Queries `mdma playback now` on startup for initial state
- Click actions: left=play, middle=skip (stop+play), right=stop
- Gateway address passed as CLI argument (no env var dependency from polybar)
- Polybar `format-prefix` ensures clickable icon even when stopped

---

### ~~6. Web UI Player Controls~~ — COMPLETE (Feb 23, 2026)

**Why next:** The console (`mdma-console`) is a stub. It needs to be a usable player interface — the first front-end that isn't the CLI. This is what beta testers will interact with.

- Now playing display (track, artist, position)
- Queue view (current queue, highlight playing track)
- Basic controls: play, stop, next, queue append/remove
- Search and browse library
- Uses pub/sub for live updates (no polling)

---

### ~~7. ZIP Upload for Library Ingestion~~ — COMPLETE

Web upload via console operational. CLI `mdma upload` deferred — web workflow sufficient for now.

- ~~Extract `extract_zip_to_inbox` from `mdma-bandcamp` into a shared component~~ — DONE (`components/inbox_utils/` exists)
- ~~Add `Upload` command to gateway protocol (accepts file bytes + source metadata)~~ — DONE
- ~~Gateway: receives file, extracts to inbox, triggers ingest, returns hashes~~ — DONE
- ~~Supports: ZIP archives (extracts audio files), individual FLAC/WAV/AIFF files~~ — DONE
- ~~Uses existing `IngestSource::Upload` provenance tracking~~ — DONE
- CLI: `mdma upload <file>` — deferred; web workflow sufficient for now

---

### ~~8. MP3 Support~~ — COMPLETE

MP3 decoding enabled in Symphonia. Library accepts .mp3 files in inbox. 8 MP3 tracks in library alongside 339 FLACs.

- ~~Add MP3 decoding to playback engine (Symphonia supports it — enable the feature)~~ — DONE
- ~~`mdma-library` must accept `.mp3` files in inbox alongside `.flac`~~ — DONE
- ~~`mdma upload` (priority 7) already handles getting files onto the Pi~~ — DONE

---

### ~~9. Track Export (`mdma export`)~~ — COMPLETE

CLI `mdma export` operational. Reads hashes from stdin, pulls audio from Pi via gateway, transcodes to AIFF/WAV. Console export endpoint also working.

**Interface:**

```
mdma search --artist CBL | mdma export --format=aiff --output ./export/
cat my_hardcore_techno.plist | mdma export --format=aiff
mdma search --bpm 128-132 --key 8A | mdma export --format=aiff --output ./rekordbox-prep/
```

- ~~Reads content hashes from stdin (one per line, piped from `mdma search` or playlist files)~~ — DONE
- ~~Pulls audio from Pi via gateway~~ — DONE
- ~~Converts to target format (AIFF/WAV)~~ — DONE
- ~~Writes to output directory with metadata-based filenames (Artist - Title.aiff)~~ — DONE
- ~~Runs on the laptop, not the Pi~~ — DONE
- Console export endpoint also working

**Smart format selection (Feb 25, 2026):**
- `--lossless-format` and `--lossy-format` CLI flags for per-category format selection
- `FormatCategory` enum classifies source formats as lossless (FLAC, WAV, AIFF) or lossy (MP3, AAC, OGG)
- `--format` still works as blanket override; new flags enable smart per-source decisions
- 75 tests passing

**Guiding use case:** Rekordbox preparation — export a set of tracks as AIFF, import into Rekordbox for club/CDJ use. But the tool is format-generic, not Rekordbox-specific.

**Shared infrastructure:** The `audio_transcoder` component is reused by Rekordbox Sync (Priority 12) and Virtual CDJ (Priority 13).

**Later:** `mdma rekordbox export` wraps `mdma export` + generates Rekordbox XML with BPM, key, artist, title. Identity mapping facts for round-trip sync.

---

### ~~Infrastructure: Git-flow, Conventional Commits, CI, Release Workflow~~ — COMPLETE (Feb 25, 2026)

Developer tooling and process improvements to support sustainable releases.

- **Git-flow branching**: `develop` branch established, gitflow CLI added to devenv. CI runs tests on all branches; packages built only on main/master.
- **Conventional Commits**: Skill file (`.claude/skills/conventional-commits/SKILL.md`) added. All commits follow `<type>(<scope>): <description>` format enforced by agent workflow.
- **Documenter agent**: Agent definition added for release workflow README updates.
- **Release process**: 9-step git-flow release workflow documented in `.claude/skills/mdma-devops/references/releases.md`.
- **DevOps skill overhaul**: Ansible references removed. xbps command reference added. Provisioning and recovery docs updated.
- **CI split**: Test job (all branches) separated from build-and-publish job (main/master only).

---

### ~~10. Bandcamp Configuration~~ — COMPLETE (Feb 25, 2026)

Web-based configuration for Bandcamp cookies and username via mdma-console. Fresh installs can configure bandcamp through the web UI at http://mdma-909.local/bandcamp/config.

- Web UI form for cookie and username configuration
- Cookies stored in Netscape format at `/var/lib/mdma-bandcamp/cookies.txt`
- Username persisted to `/etc/mdma/bandcamp-username`
- Service restart after configuration update

---

### 10. Playlists ✅

Playlist CRUD, piping support, and containment queries. Playlists are stored as
plain-text files (one content hash per line with comments). Fully composable in
Unix pipes.

- `playlist create/delete/rename/list/get/add/remove`
- `playlist get` reads names from stdin (pipe from `playlist list`)
- `playlist contains` with `--all`, `--at-least N`, `--no` flags
- Playlists stored on NVMe at `/music/playlists/`

**Status:** Complete (v0.4.0).

---

### ~~11. Stream Management (Silence → Off)~~ ✅

- Auto-shutdown PipeWire stream after N seconds of silence (queue empty, no track playing)
- Auto-restart when a track is queued/played
- Quality-of-life, not a blocker

**Status:** Complete (v0.4.0). Idle timeout hardcoded to 5 seconds; configurability deferred.

---

### ~~Milestone 1 and the Gateway~~ (was Where We Are)

**Milestone 1 Part 1 (Pi Provisioning): COMPLETE**

NVMe boot working. mdma-console stub deployed. `just deploy-dev` working.

**Milestone 1 Part 2 (Music Library): Operational**

mdma-library running with nng IPC. 347 tracks indexed. Bandcamp sync operational. mdma-cli for search/list/facts from laptop.

> **Note (updated v0.16.0):** `mdma-acid` is a running standalone service. All library fact reads and writes now go through ACID over IPC — the last direct file accesses were removed in #71. ADR-001 is Accepted. Priority 15 Phase A is complete; Phases B–D (EAVT indexes, filtered subscriptions, derived facts) are the remaining work.

**Milestone 1 Part 3 (Audio Playback): COMPLETE — Feb 20, 2026**

Playback bugs fixed and verified on real hardware. 192 kHz upsampled output through iFi USB DAC. Full chain working.

**Gateway + Packaging: COMPLETE — Feb 22, 2026**

All services behind the gateway. Only port 5555 exposed. void-packages as single source of truth for run scripts. Clean deploy from laptop via `just deploy-*`. Verified end-to-end: ping, status, search, queue, playback, source commands all work through gateway.

---

### ~~TUI Client~~ — COMPLETE (v0.8.0, extended in v0.13.0)

Terminal-based player interface. Real-time display of now playing, queue, search. Runs on the laptop. Talks to the gateway.

Think: `cmus` or `ncmpcpp` but for MDMA. Built with ratatui. Multi-pane tabs (nnn-style), field-aware search grammar, DJ shortcuts (add-playing, play-immediate, cut/paste, undo), modal keybindings, command palette, live event sync.

---

## Update History {#update-history}

- **2026-12-27:** Sections keyed and the open issues sorted under them (`roadmap:`): Active Priorities split into one section per priority; Before Beta split into onboarding, security, updates and reliability; a new Recordings section. Brought in step with VISION.md: the console is the listening app and the 101 remote the main control to be; mdmamp, virtual decks for mixlists and the multi-deck UI removed; the MIDI mixing step stays, open until Joakim decides. #69 (NVMe dropout) shown as fixed.
- **2026-12-10:** Re-prioritised around Joakim's flow (import → rekordbox analysis → USB → CDJ): MDMA becomes the master and the Virtual CDJ the end goal. New Priority 20: M1 stick into MDMA collecting everything (every pdb field, My Tags, every key notation, metadata first, audio only for tracks the library lacks, `--unanalysed` export); M2 musical time (micro-BPM fixed point, beat-anchored cues, ADR-059); M3 metadata editing, single and bulk, CLI items from args or stdin (ADR-058); M4 overview waveform with skip points and a full-width zoomable beatgrid editor; M5 stick audio for new nodes; M6 final USB from the node with history kept and rekordbox-stick conversion; M7 beat grids without rekordbox (aubio, measured first); M8 Virtual CDJ, gated on a solid roundtrip (ADR-060); M9 track structure and set roles generating hot cues (ADR-061). MDMA user edits now win over rekordbox imports. The XML import goes to maintenance; the CLI audio upload, key detection and the tempo-map half of #205 are deferred.
- **2026-12-10 (later):** Virtual CDJ moved ahead of track structure (M8 ↔ M9).

- **2026-04-27 (v0.16.0):** ACID is now sole reader and writer for all facts (#71). All six direct `facts.jsonl` read sites and two write sites in the library removed. New ACID protocol operations: `RetractFacts`, `ReadEntity`, `RetractOk`, `EntityFacts`. `IndexedTrackInfo` gets `item_id`. `event_cursor` for incremental `TrackStarted`/`TrackStopped` reads. ADR-001 accepted. INSTALL scripts for all 8 services now create `/var/log/<svc>` at install time. `dirs` and `socket2` added to `Polylith.toml` (profile drift fix). Folded hotfixes: v0.15.5 — library bootstraps from ACID fully, no file fallback, fail-loud on ACID errors, ACID logs its backend; v0.15.4 — `replay_from_file` for in-memory backend, CI production profile wired.

- **2026-04-27 (v0.15.3):** Beacon provisioning fixes: stage 3 false-skip resolved (`blkid` replaces `lsblk`), `cmdline.txt` on both SD and NVMe references NVMe PARTUUID, `/music` subdirs created and chowned, `bandcamp.conf` seeded from `.example`, `authorized_keys` set to 0600 (was 0664, silently rejected by OpenSSH). Logging redesign: services log to disk via `svlogd`; beacon UI tails on-disk log; `/logs` page lists rotated logs.

- **2026-04-21 (v0.14.0):** Console: queue playlists; reorder queue with ↑/↓. CLI: `--not` with stdin excludes, `--played never` filter, sort by `start`/`stop`. Library: `TrackInfo` exposes `last_started` and `last_stopped`.

- **2026-04-19 (v0.13.0):** TUI: field-aware search grammar (`:artist`, `:bpm`, `:title`, `:added`, `:history`), live search on every keystroke, multi-pane tabs (`1`–`5` left / `6`–`0` right, nnn-style clone-on-empty), DJ shortcuts (`A` add-playing, `P` play-immediate, `d`/`p` cut-paste, `Shift+J`/`K` block move, `u` undo). Input-capturing panes no longer leak keys. Album drill-down sorts disc/track asc. Inbox ignores `._*` sidecar files. CLI: `mdma search --added -7` hyphen-prefix date. Playback engine: MP3 zero-padding bug fixed (no more roboty MP3), decoder moved to `std::thread`, mixer busy-spin and silence-pad both eliminated, output uses source native sample rate (44.1 kHz MP3 no longer upsampled), flush-on-track-change (~50 ms skip latency), `allowed-rates` PipeWire config. Library: `playlists/` auto-created on startup and before writes, retract-aware fact fold. Bandcamp: `mdma source check-item`, `check-updates [--apply]`, `resync` for on-demand stale detection.

- **2026-03-12 (v0.8.0):** mdma-tui v0.2.0: dual-pane terminal UI (browser left, queue right). Modal keybindings — Normal mode for navigation, Playback mode for transport. Command palette (`:`) for play/pause/stop/next/clear/quit and pane switching. `q`/`Q` queue append/next. `?` help overlay. Live queue sync via event bus subscription. mdma-playback v0.6.0: Play/PlayQueue now resumes a paused track instead of popping the queue. nng-transport: 5-second send/recv timeouts on all client sockets.

- **2026-03-09 (v0.6.0):** Album view sorted by DiscNumber + TrackNumber. AddedAt tracking: every ingested track records when it was added, queryable via `--added` CLI flag (date expressions) and sortable with `mdma sort added`. Album art cache: album-level cover art served as fallback when tracks have no embedded art. New `date_expression` crate with relative date syntax (`~`, `^`, `$`, `+/-N`, `/`-separated components) integrated into all date queries. CI: git-hooks input added to devenv.yaml.

- **2026-02-25:** Smart export: per-category format resolution (`--lossless-format`, `--lossy-format`). Infrastructure: git-flow branching, conventional commits skill, CI split (test all branches / publish main only), 9-step release workflow, devops skill overhaul (Ansible removed, xbps added), documenter agent defined.

- **2026-02-23:** Priorities 7+8 implementation started. library_crawler removed (replaced by library_service). New Priority 9 (Track Export) added — composable `mdma export` command for Rekordbox/CDJ workflow.

- **2026-02-23:** Priority 6 (Web UI Player Controls) complete.
  - Now playing display with track title, artist, album, BPM, key, duration
  - Queue view with remove buttons, clear all
  - Player controls: play queue, stop, skip
  - Library search with artist/BPM/key filters, add-to-queue from results
  - SSE event bridge: live updates from playback pub/sub events
  - Package management, inbox ingestion, bandcamp sync all in single-page UI
  - **Next:** Priority 7 -- ZIP Upload for Library Ingestion

- **2026-02-23:** Priority 5 (Polybar Widget) complete.
  - First external pub/sub consumer — proves event model from a separate process
  - Shell script: subscribes to events, resolves hashes via `mdma search`, outputs to polybar
  - Click actions: play/skip/stop with full gateway path
  - Gateway address as CLI argument (no env var needed from polybar)
  - **Next:** Priority 6 — Web UI Player Controls

- **2026-02-22 (night, late):** Priority 4 (Pub/Sub Events + Play History Facts) fully complete.
  - event_protocol crate with topic-prefixed wire format
  - Playback publishes TrackStarted/Ended/Stopped/QueueChanged via Pub0
  - Gateway bridges IPC events to TCP 5556 (raw byte passthrough)
  - CLI: `mdma subscribe` with artist/title lookup for TrackStarted
  - Played/Skipped facts written to fact stream
  - All deployed, smoke tested (6/6 pass)
  - **Next:** Priority 5 — Polybar Widget

- **2026-02-22 (late):** Priority 3b (Codebase Cleanup) fully complete.
  - 6 dead crates removed, console migrated to gateway_client
  - All clippy warnings resolved, dead code removed
  - Agent workflow established: code-minion → rust-architect → commit
  - `cargo build`, `cargo clippy`, `cargo test` all clean (0 warnings)
  - **Next:** Priority 4 — Pub/Sub Events + Play History Facts

- **2026-02-22 (night):** Roadmap restructured — pub/sub + play history facts moved to priority 4.
  - Pub/sub events (`track_started`, `track_ended`, `position_update`, `queue_changed`) are prerequisite for all live UIs
  - Play history facts: `played` and `skipped` facts via stainless_facts — enables play count, never-played, recently-played queries
  - Polybar widget added as priority 5 — first pub/sub consumer, immediate dev value
  - Web UI moved to priority 6, MP3 to 7, Bandcamp config to 8, Stream management to 9

- **2026-02-22:** Priority 3a fully complete — gateway deployed and verified on Pi.
  - All services behind gateway: only ports 5555 (gateway) and 80 (console) exposed
  - Library and playback run IPC-only (no more `--tcp` flags, no ports 5557/5558)
  - void-packages as single source of truth: srcpkg entries with templates + run scripts (extended to INSTALL/REMOVE, depends, descriptions and the rootfs overlay, with a CI verify step)
  - Package scripts and deploy recipes copy run scripts from void-packages (no heredocs)
  - CLI: `LibraryBackend` + `PlaybackBackend` enums with Direct/Gateway variants
  - Deploy recipes handle first-time install (wait for runit supervise directory)
  - devenv.nix: only `MDMA_GATEWAY` env var, `mdma-status` checks gateway + console
  - Provisioning (stage5): installs and enables all 6 services
  - Verified: ping, status, search, list, queue, playback play/stop/now, source list/status
  - **Next:** Pub/sub events, codebase audit, or full reinstall validation

- **2026-02-21 (night):** Priority 3a (Gateway) code complete.
  - `source_protocol`: unified request/response for all music sources (Ping, GetStatus, Sync, ListDownloads, Cancel, Pause, Resume)
  - `gateway_protocol`: envelope wrapping library, playback, source, and ListSources
  - `gateway_client`: typed NNG client with `library_request()`, `playback_command()`, `source_request()`, `list_sources()`
  - `mdma_gateway`: single TCP entry point, routes to library/playback IPC + auto-discovered sources in `/run/mdma/sources/`
  - `mdma-bandcamp` adapted: uses `source_protocol` instead of `bandcamp_ipc_protocol`, socket at `/run/mdma/sources/bandcamp.sock`
  - CLI: `Commands::Bandcamp` → `Commands::Source` (list/sync/status/downloads/cancel/pause/resume)
  - CLI: `--gateway`/`MDMA_GATEWAY` for single-address mode; direct IPC fallback preserved
  - Deprecated: `bandcamp_ipc_protocol`, `bandcamp_ipc_client` (still in workspace, unused)
  - All 22 tests pass, workspace builds clean
  - **Next:** Deploy gateway + updated bandcamp to Pi, verify end-to-end, then pub/sub events

- **2026-02-21:** Priority 2 fully complete. Queue, search, sort, pipe composition, and CLI polish all done.
  - `queue replace`: atomic queue swap from stdin (shuffle, playlist load, re-sort)
  - `queue edit`: opens queue in `$EDITOR`, applies via `queue replace`
  - Persistent queue: `queue.json` saved on every mutation, restored on service restart
  - `mdma sort`: stable sort by bpm/title/artist/album/duration, chainable for multi-key
  - Stdin intersection filter on search: piped hashes narrow results
  - Unified playlist format: 8-12 hex first token = track entry, everything else ignored
  - Colored tabular output: `corsett` column sizing + `colored` ANSI — hash/artist/title/duration columns
  - TTY-aware: colored table in terminal, composable canonical format when piped
  - Fixed playback service cwd (relative blob paths required `/music` working directory)
  - Fixed `queue remove` short hash resolution
  - **Next:** Priority 3 — Single API Gateway + Pub/Sub Events

- **2026-02-20 (night):** Priority 2 complete. Rich search operational.
  - `library_search` crate: TrackQuery with Initialism/Contains/Regex/Numeric/Duration/Key
  - All-caps treated as initialism (`CBL` → Carbon Based Lifeforms)
  - `mdma search fact-values-for <FACT_TYPE>` for value discovery
  - `deploy-library` justfile bug fixed (TCP flag was dropped on each deploy)
  - Stray test playback process killed (was burning a full CPU core for 39 hours)
  - Observed: 44.1→192 kHz upsampling uses ~2.5/4 cores; configurable rate deferred
  - **Next:** Priority 3 — Single API Gateway + Pub/Sub Events

- **2026-02-20 (evening):** Resampler complete. Queue and now-playing operational.
  - `rubato` resampler done: 192 kHz output confirmed on iFi DAC
  - Queue overhaul: stores `ContentHash` + path pairs, exposes hashes (not paths)
  - `queue list`: tty-aware human display (artist/title/duration) or raw hashes when piped
  - `queue remove`: by arg or stdin, composes with `queue list | dmenu | queue remove`
  - `playback now`: shows currently playing track, same tty-aware format as queue list
  - `ContentHash` moved to `playback_primitives` — cross-service identifier without new deps

- **2026-02-20:** Playback bugs fixed and verified. First real playback milestone complete.
  - Rymden3000 (24-bit / 44.1 kHz) plays at correct speed and full fidelity
  - New vision locked: 192 kHz always-on upsampled stream via `rubato`
  - Architecture decisions locked: single NNG gateway, stainless_facts mandatory, in-memory queue
  - Roadmap restructured around four ordered priorities: resampler → queue+search → gateway+pubsub → cleanup
  - Renamed MDMA_ROADMAP.md → ROADMAP.md at project root

- **2026-02-19:** First end-to-end playback achieved
  - Applescal - Cymbals Rush played from laptop CLI through Pi to iFi USB DAC
  - Full chain: mdma CLI → TCP → mdma-library → mdma-playback → PipeWire → iFi
  - Stock Void PipeWire service works headless (WirePlumber via context.exec drop-in)
  - Cross-compilation pipeline: aarch64 PipeWire sysroot, cargo-zigbuild with glibc 2.38
  - Known bugs at time: playback too fast (sample rate), stop didn't stop

- **2026-02-18:** Bandcamp integration operational
  - mdma-bandcamp service running on Pi (async NNG + tokio)
  - 114-item Bandcamp collection syncing
  - ZIP extraction for albums, single FLAC rename for tracks
  - nng_transport component extracted (shared mDNS resolution via avahi)

- **2026-02-12:** Library service fully operational
  - mdma-library with nng IPC, stainless-facts, content-addressed blob storage
  - mdma-cli tool with partial hash matching
  - Fixed stainless-facts locking for concurrent read/write

- **2026-01-12:** Milestone 1 Part 1 complete
  - NVMe boot working with kernel sync
  - mdma-console stub deployed
  - Development workflow operational

- **2025-12-16:** Beacon operational on real Pi 5
