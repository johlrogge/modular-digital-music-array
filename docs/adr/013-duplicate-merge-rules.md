# ADR-013: Duplicate merge rules — latest wins per attribute, newest blob kept, auto-merge only within one purchase

## Status

Accepted — 2026-11-03

## Context

ADR-010 (AudioHash v1) and ADR-012 (PcmHash v1) define tag-independent identity facts. They are computed at ingest and by an explicit backfill, never at startup (ADR-010 l.28, ADR-012 l.25). Neither ADR says how duplicates are merged. ADR-010 l.45 requires that identical audio on different releases "must preserve release context or be user-confirmed".

ADR-004 defines hard replace:
- `Replaces(old)` and forward-inherited ancestors on the new track;
- retract-all on the old track;
- eager playlist rewrite, plus lazy `PlaylistGet` repair.

Today hard replace is only reachable for a newly ingested file, through `library track replace` (`handle_track_replace`, components/library_service/src/service.rs:2071).

Observed on stage2, Bandcamp item `p387309426` (Tagliabue, "Espansione"):
- It was first a one-track prerelease, album "Espansione - Part III & IV" (June).
- The full release later appeared as "Espansione - Part 3 & 4" (September) under the same ItemId, and was downloaded again.
- The audio frames and STREAMINFO MD5 are byte-identical. Only VORBIS_COMMENT differs.
- The result is two live tracks and an ambiguous playlist-import match.
- 6 of 242 items show this two-date pattern.

The Bandcamp source never writes `Replaces`. Two paths re-download without linking:
- A forced resync logs a failed `retract_source_facts` and continues (projects/mdma-bandcamp/src/service.rs:643-656).
- A sync with the library unreachable falls back to cache-only dedup and returns the whole collection (service.rs:251-284).

## Decision

**Detection.**
- Two live tracks are duplicates if they have equal AudioHash v1 or equal PcmHash v1.
- Hashes are compared only within the same version.
- A group is a connected component of that relation.

**Automatic vs confirmed.**
- A group is merged automatically only if every member has at least one ItemId, one ItemId is common to all members (same purchase), and no member is soft-deleted (ADR-003). ItemId is a set, since a merged track holds the union of its members' ItemIds.
- Every other group (no common ItemId, no ItemId, or a soft-deleted member) is listed for user confirmation and never merged automatically (ADR-010 l.45).
- A user-confirmed merge uses the same operation as an automatic one.

**Winner.**
- The newest copy wins: the one with the latest AddedAt. Ties go to the lowest ContentHash, so the choice is deterministic.
- All other members are losers.
- The winner's blob is kept, so the file's embedded metadata is the most recent.

**Fact rules: latest wins, per attribute.**
- "Latest" means the ACID fact timestamp of the live assertion.
- The merged track carries exactly what a single entity would show if all members' facts had been asserted on it.
- **Scalar attributes** (Title, Album, Bpm, Key, Energy, …):
  - The value with the latest timestamp across the group wins.
  - If the winner already holds it, nothing is written. Otherwise it is asserted on the winner with its original `FactSource`.
  - Values that lose on an attribute are not carried over.
- **Origin** has no precedence: user and source facts compete on timestamp only. Copied facts keep their original `FactSource`, so a later `retract_source_facts(bandcamp)` still removes only Bandcamp-origin facts.
- **Multi-valued attributes** (StyleDescriptor, cue points, Bookmarked per scope, ItemId): the union of the members' values. ItemId is united so that every purchase stays known to the source: a retired copy's ItemId would otherwise vanish from the index and the source would download it again on every sync.
- **File-derived attributes** are always the winner's and are never copied: FilePath, Format, DurationSeconds, Bitrate, FileSizeBytes, HasAlbumArt, EncoderSoftware, EncodedBy, CoverArtPath, AudioHash, PcmHash.
- **AddedAt: latest wins, generally.** This applies to MDMA's projection of AddedAt for every track, not only in merges. There is no "first seen" and no list of values. The projection rule changes from keep-first (service.rs:357) to keep-latest.
- **Replaces:** the winner asserts `Replaces(loser)` plus every `Replaces(X)` the loser carried (ADR-004 forward inheritance), deduplicated and never pointing at itself.
- **Play history** (TrackStarted/TrackStopped) is not copied (re-asserting would restamp the events). Instead the projection follows `Replaces`: a track's play history includes the plays recorded on every hash it replaces (transitively), with their original timestamps. This applies to dedup merges and to ADR-004 `track replace` alike.

**Mechanism.** A generalised ADR-004 replace, merge(winner, loser), for two existing tracks:
1. Read both entities from ACID. Gather the loser's ancestors before retracting.
2. Assert the carried facts and `Replaces` on the winner, with source tool `mdma-dedup`.
3. `retract_all_entity_facts(loser)`.
4. Eagerly rewrite playlists from loser to winner. Lazy `PlaylistGet` repair is unchanged.
5. Move the loser's blob from `/music/blobs`, and its extracted cover art if no live track references it, to `/music/archive/`, keeping the relative layout (`archive/blobs/...`, `archive/cover-art/...`). The move is a `rename`; a name already taken in the archive is never overwritten, the file gets a numbered name instead. Only do this once steps 2–3 are durable in ACID. A merge never deletes a file: the archive is emptied only by the explicit command `mdma library archive empty` (`mdma library archive` lists it).

For groups of more than two, merge each loser into the winner in turn.

Archiving is product behaviour. It is unrelated to operator rules about `/music`.

**Crash safety.**
- Facts are written first and files moved to the archive after.
- A merge is idempotent: carried values that are already present are not re-asserted, and `Replaces` is deduplicated.
- A crash before step 3 leaves the group detectable, and a rerun completes it.
- A crash after step 3 leaves a merge orphan: a blob with no live facts whose hash appears in a live `Replaces` fact from `mdma-dedup`.
- An idempotent cleanup archives (moves, never deletes) merge orphans only, re-checking liveness immediately before each move. It runs with `dedup --apply` and after an ingest merge. Emptying the archive is always an explicit user command and is confined to `archive/`.
- Other `NoLiveFacts` orphans, including ADR-004 replace leftovers, are not touched.
- **Retire gate.** Every path that retires an entity (`retract_all_entity_facts`: ADR-004 replace, the merge in step 3) and every out-of-band writer that asserts facts on existing entities (e.g. the identity backfill) serialises on one `retire_gate` in the library service. A writer re-checks liveness under the gate right before writing, so it cannot resurrect an entity retired concurrently. Lock order: `retire_gate` before the projection cursor.

**Where it runs.**
- **Explicit `dedup` scan** (CLI/IPC). It lists automatic and confirmation groups. `--apply` merges the automatic groups only.
- **Self-healing at ingest.** Once AudioHash v1 is computed for a new track, it is merged with any live, not soft-deleted track that shares its source ItemId (against any of the live track's ItemIds) and AudioHash. The decision uses the same grouping rule as the scan. The newest copy wins (the scan's rule; on ingest that is the new copy, unless an older copy has just gained the ItemId of a newer one, in which case the newer one wins). PcmHash-only matches are left for the scan.

**Hardening of the Bandcamp source.**
- `queue_item_forcibly`/resync must not ignore a failed `retract_source_facts` or an unreachable library. It returns an error and does not queue.
- Normal sync must not treat the collection as new when the library is unreachable or the `has_facts` query fails. It defers instead of falling back to cache-only dedup.

## Why

- Latest-per-attribute matches the existing single-entity projection, where the last assertion wins. A merged track therefore behaves as if it had always been one entity: the newest tags win, and user work that exists only on an older copy survives.
- Keeping the newest blob keeps the file on disk consistent with the newest facts, which matters for export and Rekordbox.
- A common ItemId plus exact identity is the narrowest condition under which the copies are certainly the same product. Different releases carry release context that must not be silently discarded (ADR-010).
- Reusing ADR-004 keeps one replace model, one playlist repair path and one ancestry rule.

## Alternatives considered

- **User origin always outranks source origin.** Rejected: it departs from single-entity semantics, and a stale user value could never be corrected by newer tags.
- **Keep the oldest blob and rewrite its tags.** Rejected: rewriting the file changes its ContentHash, which is the entity key.
- **Auto-merge across ItemIds.** Rejected (ADR-010 l.45). Such groups are listed for confirmation instead.
- **Earliest AddedAt, or a list of AddedAt values.** Rejected: re-acquired or re-released material should surface as recently added.
- **Delete all `NoLiveFacts` orphans.** Rejected: the scope stays limited to merge losers. Garbage-collecting ADR-004 leftovers is a separate decision.

## Consequences

- A track that is re-ingested or merged shows its newest AddedAt, so it appears in "recently added" again. This is intended.
- The AddedAt projection change lives in MDMA (library_service on develop, library_projection on the offline branch). stainless-facts may later provide a generic LatestWins fold strategy for it (johlrogge/stainless_facts issue).
- The protocol additions (dedup scan/apply) change `library_ipc_protocol`. Per ADR-004, gateway, library and console are redeployed together.
- A backfill is required before the scan is meaningful. Costs on a Pi 5: AudioHash about 4 s/GB, PcmHash about 36 s/GB. Both stay explicit and low priority.
- A merge is recoverable at the file level: the loser's files sit in the archive until the user empties it. Emptying is irreversible, and automatic merges still require exact identity plus a common ItemId.
- ADR-012 was accepted on 2026-11-03, so PcmHash facts may be written (backfill `--pcm`); its preimage is now frozen and any change requires a new version.
- PcmHash groups within one ItemId can differ in container, so the kept blob may be WAV rather than FLAC. The samples are identical by definition.
- The projection resolves play events through the `Replaces` chain, so last-played / play counts on a merged or replaced track include its predecessors' plays. Events keyed by short hashes (#86) must resolve to the full hash before this lookup.

## Related

ADR-003 (entity key, soft delete) · ADR-004 (hard replace, `Replaces`, redeploy-together) · ADR-010 (AudioHash v1; release context) · ADR-011 (read-your-writes after each merge write) · ADR-012 (PcmHash v1) · issue #55 (tiered track identity)

## Amendment 2026-11-20: `EncodedFrom` is united on merge

`EncodedFrom` (ADR-037, the ContentHash of the source file a blob losslessly rebuilds) joins the multi-valued attributes that a merge unites, with StyleDescriptor, cue points, Bookmarked and ItemId. The winner then still recognises every source file converted into any member as a duplicate at ingest (`library_projection::track_encoded_from`). It is not file-derived: it names the sources, not the winner's file.

## Amendment 2026-11-17 (Joakim decided): the cover follows the `Replaces` chain

If there was a cover and the recent file has none, aggregation follows the replacement chain.

- **Effective cover.** A track shows its own `CoverArtPath`; with none of its own it shows the cover it inherits from the nearest track up its `Replaces` lineage that had one (`IndexedTrackInfo::effective_cover_art_path`). It is the cover the read side (`TrackInfo.cover_art_path`) and the album covers (`AlbumCovers`, ADR-030 §1.3) use, on the node, the stub and the replica alike.
- **One fold, no copy.** The merge still never copies `CoverArtPath` and `CoverArtPath` stays the file's own fact (the "file-derived" rule above is unchanged). The projection follows `Replaces` the way it follows it for plays: `LineageLog` (it was `PlayLog`) remembers the cover events of each hash even after the merge retracts them, and `LineageLog::apply_to` sets the inherited cover from the lineage it already resolves (`ResolvedLineage`, the one walk of `Replaces`). Facts are the same on every node and replica, and so is what they derive.
- **Retired-at rule.** The inherited cover is the cover the lineage member had live at the moment it was first replaced, taken from the member that was replaced most recently. This is the nearest ancestor even when dedup picked winners by quality, so that assertion time does not follow chain depth (a FLAC with an older cover can win over an MP3 with a newer one; the next heir shows the FLAC's cover, and not the MP3's, which stays on disk as the FLAC's fallback until the orphan cleanup sweeps it). Per hash, the log keeps in stream order the cover assertions and retracts and a `Retired` mark where a `Replaces` of it is asserted. A key is folded with the ADR-018 retract rule: a `Retired` closes it and takes the snapshot of the cover live at that moment. While it is closed, the merge's own retracts and the `Replaces` that later winners inherit forward change nothing. A cover asserted after it (the track is ingested again) reopens the key, as a re-ingested track starts clean: the retracts count again and the next `Retired` takes a fresh snapshot, so a cover retracted after the re-ingest is not inherited by the second merge.
- **Retracts before the replacement are honoured.** Both merge paths write `Replaces(loser)` before they retract the loser's facts, so a cover retracted before it was the user's intent and is not inherited, and the merge's own retracts come after it and are ignored. A `Replaces` that is retracted later (an unmerge) ends the lineage, and with it the inheritance. The order of the stream matters for covers (not for plays): a log is appended to in stream order and merging appends what was recorded later.
- **Archiving.** Step 5 archives the loser's cover file only if no live track holds it, as its own cover or as the one it inherits (`cover_art_path == rel || inherited == rel`). The nearest ancestor's file is never archived, so a winner whose own cover is retracted later falls back to a file that still exists. A winner without a cover of its own keeps the loser's file in `cover-art/`. A file an earlier merge kept as the fallback of a track that was itself replaced later, and that is no longer anyone's, stays in `cover-art/` until something archives it. For dedup lineages, `cleanup_merge_orphans` sweeps such leftover cover files on the next dedup pass. Lineages from ADR-004 `track replace`, and links not sourced from mdma-dedup, are not swept yet (issue #108, "Sweep cover-art files no live track holds"). When a refresh of the lineage could not read the whole stream, every cover counts as in use and nothing is archived.
- **`HasAlbumArt` is unchanged.** It describes the blob (the embedded picture) and stays the winner's own value.

## Amendment 2026-12-07 (Joakim decided): PcmHash for every ingest, purchases absorb copies without an ItemId, `dedup --deep`

### Context

On the beta node the same Bandcamp purchase was in the library twice and was not seen as a duplicate:
- the tester's console upload of the `aiff-lossless` download, converted to FLAC at ingest (ADR-037): it has `PcmHash` and `EncodedFrom`, no ItemId;
- the Bandcamp source's own FLAC download: `Source(bandcamp)`, `ItemId`, no `PcmHash`, and a different AudioHash (libFLAC 1.4.2 at Bandcamp ≠ our `flac`).

Four gaps combined:
- Ingest computes PcmHash only on the conversion path (`BlobFactSet::INGEST` has `pcm_hash: false`, `components/library_service/src/identity.rs`).
- The self-heal after ingest groups by AudioHash only (`self_heal_group`, `service/dedup.rs`); the scan uses both hashes.
- A group in which one copy has no ItemId is `NoItemId`, "needs confirmation" (`build_group`).
- `mdma library identity backfill --pcm` exists but is a separate manual step nobody knows to run.

ADR-037 Phase 9 hit the same case on stage2 and left open whether the default winner should be the copy with the ItemId.

### 1. Every ingest gets a PcmHash, in the background

- **One path for every ingest.** After every stored ingest (plain, conversion, AIFF blob) the live hash is queued for the **identity worker**. The worker computes what `BlobFactSet::missing` says the track still lacks. The conversion path has written its PcmHash already, so its item ends at the re-check with nothing to write. There is no format test: PcmHash of an MP3 is "unsupported" without a decode and gives no fact (ADR-012).
- `BlobFactSet::INGEST` stays AudioHash only. The request thread never decodes.
- **One worker, one lane.** The identity worker is today's backfill worker made long-lived: one thread, one queue.
  - Ingest items go before the planned items of a backfill run.
  - An explicit `IdentityBackfill` run plans its items into the same queue and keeps its own `IdentityBackfillProgress`, which counts only the run's items (the protocol is unchanged).
  - `CancelIdentityBackfill` drops the run's remaining items, not the ingest items.
  - Two hashing threads never run at once.
- **Writes go the backfill's way.** Under `retire_gate`, the worker re-checks liveness and what is still missing, then writes through its own ACID client. It then catches up the projection for that write (ADR-011): once per item, not once per run, because the self-heal (2) reads the projection.
- **Not in playback's way:**
  - nice 19 and the idle IO class (`lower_current_thread_priority`, the conversion worker's pattern);
  - `drop_page_cache` after each file;
  - a single-threaded decode;
  - a duty-cycle sleep after each item, proportional to the time the hash took (see the factors below);
  - it waits while the conversion worker holds a job: one heavy background job at a time.
  - **Pacing follows playback** (ADR-039 §5.7). Per item the worker asks the playback probe. If any deck is playing (a preview included), a capture session records, or there is no answer, it sleeps 3× the hash time (at most about a quarter of one core). If every deck is idle, it sleeps 1×.
  - **The factors are node settings** (`--identity-playing-factor`, `--identity-idle-factor`, or `MDMA_IDENTITY_PLAYING_FACTOR` and `MDMA_IDENTITY_IDLE_FACTOR` on `mdma-library`; finite numbers, 0 or more, refused at start otherwise). 3× and 1× are starting points, to be tuned on stage2 and then prod; a factor below 1 is the operator's choice. The probe's socket (`--playback-socket`) and the capture spool (`--capture-spool`) are settings too.
- **Survives a restart.**
  - Queuing an ingest item writes an empty marker, `staging/identity/<hex>`.
  - The worker removes it after one attempt, whatever the outcome, so a failing file never loops.
  - At startup the markers are re-queued; a marker whose track is gone is removed.
  - This is a narrow exception to ADR-012's "never at service startup": it finishes queued ingest work, as the conversion sidecars do (ADR-037 §7). No library-wide plan runs at startup.
  - A failed hash is retried only by `identity backfill --pcm` or `dedup --deep`.
- **What the item computes.** The item is planned when it is taken, not when it is queued, with the widest scope: every identity fact `BlobFactSet::missing` reports under `IdentityBackfillScope::ALL` (AudioHash, PcmHash, DurationMs) and, under the AudioHash the track then has, its spectrum (ADR-054 §2). A track that is gone or retired by then is skipped and its marker removed. The marker is written before the ingest's facts, so a crash after the facts are durable still leaves the item to be queued at the next start.

### 2. The self-heal groups by PcmHash too: one rule with the scan

- **Triggers.** As before: after an ingest's AudioHash is durable, and when an ItemId lands on an existing track. New: whenever the identity worker writes an identity hash for a track, from an ingest item or a backfill run. The order in which the copies and their hashes arrive does not matter.
- **The group.** The self-heal takes the whole connected component that contains the track: equal AudioHash v1 or equal PcmHash v1, live, not retired, soft-deleted copies included. It decides with `build_group`, the scan's own function. The same members give the same decision. (Before, it took only direct AudioHash neighbours and left soft-deleted copies out, so it could merge a part of a group that the scan would refuse as a whole.)
- **Automatic vs confirmed (replaces the rule of the same name above).** A group is merged automatically only if:
  1. no member is soft-deleted (ADR-003);
  2. at least one member has an ItemId;
  3. the members that have ItemIds share at least one (the same purchase).

  Members without an ItemId join that purchase. Every other group needs confirmation:
  - `DifferentItemIds`: the members with ItemIds share none, whether or not other members lack one;
  - `NoItemId`: **no** member has an ItemId (before: "at least one member has none"). Same wire name, narrower meaning;
  - `SoftDeleted`.
- **Why copies without an ItemId may join a purchase.**
  - A copy without an ItemId carries no source's release context; that context is what ADR-010 l.45 protects.
  - It is identical to a purchased copy: AudioHash equality means the same encoded audio; PcmHash equality means the same samples, bit for bit.
  - In practice it is that purchase obtained another way: an upload of the Bandcamp AIFF or WAV download, a USB import.
  - The rule is per group, not per linking hash. An AudioHash link is the stronger evidence and qualifies too.
- **Neither has an ItemId: stays "needs confirmation".**
  - No source vouches for either copy.
  - Identical samples on two uploads are typically one master on two releases (album and compilation, single and EP), a deliberate retag, or an MDMA export imported again (ADR-037 decision 9). Merging would silently drop the release context ADR-010 protects.
  - Confirming costs the user one listed command, `dedup merge`.
  - A stronger automatic rule (for example, tags that agree) is a separate decision, made on evidence.
  - Two different ItemIds also stay "needs confirmation" (ADR-010).
- **Winner (replaces "The newest copy wins").**
  - Members that have the group's common ItemId come first; among them the newest AddedAt wins, ties going to the lowest ContentHash.
  - Within one ItemId this is the old rule, since every member has it.
  - For groups that need confirmation, the suggested winner (`DedupGroup::winner`, and the listed `confirm with` command) follows the same preference: a member with any ItemId before one with none, then the newest.
  - This answers ADR-037 Phase 9's open question.
- **Facts.** The fact rules above apply unchanged: scalars are latest-wins per attribute; ItemId, EncodedFrom (amendment 2026-11-20), StyleDescriptor, cues and Bookmarked are united; plays and the cover follow `Replaces`.
  - **One change: `Source` is the winner's own** (not copied, like the file-derived facts). It names who delivered the winner's file. Kept as a latest-wins scalar, a newer upload's `Source(upload)` would replace `Source(bandcamp)` on the merged purchase. This applies to confirmed merges as well.
- **What is not kept from the copy without an ItemId:**
  - Its blob is archived. For a converted AIFF that FLAC holds the `aiff` block, which rebuilds the original AIFF byte for byte, including any Serato or Traktor chunks (ADR-037). It can be recovered from the archive until `archive empty`.
  - Its newer tag values do win per attribute (single-entity semantics), e.g. an Album the user edited before uploading.

### 3. `mdma library dedup --deep`

- **One command:**
  1. compute the missing PcmHashes, with progress, resumable and cancellable;
  2. run the scan;
  3. apply the automatic merges (2);
  4. list the rest as "needs confirmation", each with its `dedup merge <winner> <losers>` command, and then any unfinished merges.

  `--deep` implies `--apply`. Plain `mdma library dedup` is unchanged: fast, no hashing.
- **The hashing runs in the library service, not in the CLI:** the files live on the node and the CLI is usually remote; the decoder lives in the library (ADR-012); only the service's single lane (1) can keep the work out of playback's way.
- **No protocol change.** The CLI composes existing requests:
  1. `IdentityBackfill { include_pcm: true }`;
  2. follow `GetIdentityBackfillStatus` with progress, the same follow loop `identity backfill` uses. If a run without PcmHash is already running, follow it to its end and then start the PcmHash run;
  3. `DedupScan { apply: true }`.
- **Resumable:** a run plans only tracks without a PcmHash, so running `--deep` again picks up where it stopped and retries failures.
- **Cancellable:**
  - `mdma library identity cancel` (existing) stops the run.
  - Ctrl-C only stops following: the run continues, and the self-heal keeps merging as hashes land.
  - A run that ends `Cancelled` is not followed by the apply: the CLI says how to resume and exits non-zero.
  - Hash failures are counted and shown. They are not fatal: the scan still runs.
- Most automatic merges happen during the hashing (2). The final apply catches groups the self-heal could not finish, and finishes unfinished merges.

### Consequences

- A new lossless track has its PcmHash minutes after ingest; a purchase and an upload of it merge on their own, whichever arrives first.
- An existing library needs one `dedup --deep`. At about 36 s/GB for PcmHash on a Pi 5, 30 GB is about 18 min of hashing: about 36 min of wall time when idle, about 72 min while playing.
- ADR-010 l.45 is relaxed only for copies with no ItemId joining a purchase they are identical to; ADR-012's "never at startup" is narrowed to the ingest markers.
- No `library_ipc_protocol` change. Only the meaning of `NoItemId` and the choice of suggested winner change. The CLI wording changes to "no copy has a purchase id" (amended 2026-12-15: the shared wording of `ConfirmationReason::describe()`).
- A confirmed merge now keeps the winner's `Source`.

## Amendment 2026-12-07 (Joakim decided): curated values outrank file and source values

### Context

Joakim's rule: an upload's file tags win only over fields the user has not changed. Today's rule ("Origin has no precedence", latest wins) breaks it: a newer upload's Album beats an older user edit. Applying the rule only at merge time would break this ADR's invariant that a merged track behaves like a single entity; a Bandcamp resync on a single entity would still overwrite user edits.

### Decision: a projection rule, not a merge rule

- For each **scalar** attribute the fold keeps two tiers: **curated** (user edits and rekordbox imports: Joakim decided a rekordbox import counts as curated) and **other** (content, library, services).
- What is shown is the latest live curated value if one exists, otherwise the latest other value.
- A retract of the curated value falls back to the other tier: "revert to the file's value", with no new request.
- The merge carry plans per tier: the newest curated and the newest other value across the group, each only if newer than the winner's in that tier.
- Multi-valued attributes stay united. File-derived facts are unchanged.
- It lives in `library_projection` only (single-fold rule), so node, stub and replica agree.
- **Provenance is shown.** Every fact already records its origin (file, service, rekordbox, user). The console and CLI show where a value comes from (e.g. "BPM 124, from rekordbox"); Joakim asked for this ("facts about facts").

**Supersedes** this ADR's "Origin has no precedence" and its rejected alternative "user origin always outranks source origin"; the objection (newer tags can never correct a user value) is answered by the fallback on retract.

**Ships with Release B** (ADR-050): no wire change, but replica and node must fold the same way, and B forces the CLI update anyway.

## Amendment 2026-12-15: what a scan says about each copy, open reasons, Find duplicates in the console

- **Members say more.** A `DedupScan` member carries `artist`, `format` and `audio` (the measured bitrate, sample rate and size, nested as `AudioProperties`), all `serde(default)`. `format` is open (`FileFormat`: a known `MusicFormat`, or the name a newer node sent, ADR-053).
- **Usage.** A member carries `usage` (plays over its `Replaces` lineage, live marks, and how many playlists name it), read from the library projection (single fold: `LineageLog`, `IndexedTrackInfo::marks`, the playlist-entry rule of `playlist_refs`). Only `DedupScan { apply: false }` fills it. With `apply`, and for the self-heal and `DedupMerge`, it is absent: deciding a merge needs none of it. Absent means unknown, never zero.
- **Open reasons, one wording.** `NeedsConfirmation.reasons` are `OpenConfirmationReason` (a known `ConfirmationReason`, or the name of a reason a newer node gives). Known reasons are on the wire as before. `ConfirmationReason::describe()` is the one wording, shared by the CLI and the console: "different purchases", "no copy has a purchase id", "a copy is deleted". An unknown reason is said by its name.
- **Console.** Library → Manage → Find duplicates lists the groups read only (`GET /api/library/duplicates`, `DedupScan { apply: false }`): the groups that need a decision first, then the safe ones; per copy, keep or merge, origin, file and usage. Merging from the console is the next slice.
- No change to the merge rules above.

## Amendment 2026-12-15: merging from the console, typed merge refusals

### Typed refusals, carried where older readers tolerate them

`DedupMerge` refused with `ProtocolError::Internal` strings. It now refuses with a typed `MergeRefusal` (`library_ipc_protocol`): `NoLosers`, `IntoItself { hash }`, `NoDuplicates { hash }` (the copy to keep is in no group, or no longer: merged meanwhile), `NotADuplicate { loser, winner }`. All are checked before anything is written, as before. `TrackPurged` (a purged copy to keep) and `FactKindTooNew` (ADR-053 §7) are unchanged.

- **Why not a new `ProtocolError` variant.** `ProtocolError` decodes strictly (externally tagged, no fallback): a CLI that predates a new variant fails to parse the whole answer (ADR-053 S3's release note). A remote CLI (Joakim's laptop, the beta tester's) is the realistic old reader of a `DedupMerge` refusal. Making `ProtocolError` tolerant first and adding the variant a release later (ADR-053 §8 ordering) would leave this slice with untyped refusals.
- **Decision: the typed kind rides inside the existing `Internal` variant.** On the wire a refusal is `{"Internal": {"message": "<sentence>", "merge_refusal": {"kind": "not_a_duplicate", "loser": …, "winner": …}}}`. An older reader ignores the unknown field (serde's default) and shows `internal error: <sentence>`, exactly what it showed before. A reader of this release decodes it as `ProtocolError::MergeRefused(MergeRefusal)`; a plain `Internal` without the field stays `Internal`. No constructor of `Internal` changes.
- **Open kinds.** A `merge_refusal` kind this build does not know (or cannot read) decodes as `MergeRefusal::Other { kind, message }`, with the node's sentence. A new kind never fails the answer.
- The gateway decodes and re-encodes the typed response; the custom (de)serialization round-trips the wire form exactly (fixture `components/library_ipc_protocol/tests/fixtures/dedup_merge.json`).
- **The typed statuses need the gateway and the library of this release.** An older gateway decodes the answer with its own `ProtocolError` and re-encodes it without `merge_refusal`: the console then sees a plain `Internal` and answers 502 with the sentence. Deploy gateway, library and console together (as ADR-004 already asks for protocol changes).
- **One wording.** `MergeRefusal`'s `Display` is the statement of the refusal. The CLI adds its hint ("see `mdma library dedup` for the groups as they are now"); the console sends the statement as the error and the page adds "The list is refreshed." Neither has sentences of its own per kind.
- **Follow-up, not done here.** A tolerant `ProtocolError` decoding (an unknown variant read as a generic refusal), so later releases can add variants freely.

### The console merges

- `POST /api/library/duplicates/merge {winner, losers}` → `DedupMerge`; `POST /api/library/duplicates/merge-automatic` → `DedupScan { apply: true }` (every automatic group, and the unfinished merges). Both answer `{merged, finished, blobs_archived, errors}`.
- **Status.** Typed refusals: `NoLosers`, `IntoItself` → 422; `NoDuplicates`, `NotADuplicate` and an unknown kind → 409 (the library's groups no longer match the request; look again). `TrackPurged`, `FactKindTooNew` → 409 as before; unknown or ambiguous hash → 422; no gateway or an unreachable library (transport) → 503 (504 when the console gave up waiting, amended 2026-12-27). A report that merged and finished nothing but has errors is a 502 with those errors; a report that merged something is a 200 that lists what is left (e.g. a file that could not be archived). Never an error as a 200. A refusal's body is `{error, reason: <kind>, …its fields}`.
- **Time.** The console waits 20 s (`MERGE_TIMEOUT`): the gateway waits at most 10 s for any library answer, plus up to 5 s to hand it on. A merge over 10 s gets the gateway's error (502), or the console's own transport timeout (503), while the library goes on merging; for one group and for all, the page says "may still be merging; the list is refreshed". Only the dial-time 503 ("Gateway not available") says nothing was sent; until #100 types the gateway's "library service unreachable", the page tells them apart by that sentence. *Amended 2026-12-27 (Joakim decided, Ludwig 1307: "Try again in a moment." only where waiting can help):* the gateway's "library service unreachable" is now a transport failure (`NngClientError::ServiceUnreachable`, read once in `gateway_client`, no wire change; #100 closed), so it is a 503, and the console's own timeout a 504; both may still be merging. The dial-time 503 is still told from them by its sentence, "Gateway not available".
- **Page.** Per group a radio group of the copies (the scan's winner checked; each with its short hash), a Merge button, and for the safe groups "Merge all n" (with no safe groups but unfinished merges, "Finish them"). "Merge all" is the library's apply, which keeps the scan's winner in every group: while a person has chosen another copy in any safe group it is disabled, and a note says to merge those groups one by one. Every merge asks first: "The other copy's file goes to the archive; its plays, marks and playlist entries follow the copy you keep. Where their details differ (tags, BPM, key, grid), the most recently set value is kept; the cue points of every copy are kept." That is what the rules above do: the loser's blob is archived (its cover files stay); plays follow `Replaces`; marks (Bookmarked) and cue points (MemoryCue) are united; playlists are rewritten to the winner; scalars (tags, Bpm, Key, BeatGrid, …) are latest-wins per attribute (the curated tier of the 2026-12-07 amendment ships with Release B and is not yet in the projection). After a merge the page says what happened (as a warning when something was left undone) and scans again.
- **CLI.** `mdma library dedup merge` says a typed refusal as the library states it, with its hint.

## Amendment 2026-12-15: keep toggles, preselection, merging a page

- **Preselection.** A scan member carries `preselected` (`serde(default)`; absent means only the winner). Of the winner ladder, only *not purged* and *has an ItemId* say a copy is better; *newest* and *lowest hash* only break ties. An automatic group preselects its winner only. A group that needs confirmation preselects every member equal to the winner on purged and ItemId: where the library cannot tell which copy is best, every candidate starts as kept. The winner is always preselected. Computed in `build_group` from the same ladder.
- **Console.** Each copy has a Keep toggle, starting from `preselected`; at least one copy stays kept. The copies not kept merge (the `DedupMerge` above) into the first kept copy in the scan's member order. Kept copies are left alone and remain a duplicate group: keeping copies records nothing, and "not duplicates" is a separate, explicit decision (D3). Groups are paged, 50 per page. "Merge this page" merges group by group, one request at a time, says what happened to each group, goes on after a refusal, stops when the node does not answer, and scans again. It replaces "Merge all"; the library's apply remains as "Finish earlier merges" while merges are unfinished. The library's apply keeps the preselection and ignores the toggles, so "Finish earlier merges" is disabled, with a note, while any safe group's kept copies differ from the preselection.
- No change to the merge rules, the protocol requests or the refusals.
