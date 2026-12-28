# ADR-063: Per-source claims are attributes; the current value is a view

## Status

Accepted, 2026-12-11 (Joakim approved the direction).

- **Number.** ROADMAP Priority 20 reserves ADR-058 (metadata editing), ADR-059 (musical time), ADR-060 (Virtual CDJ) and ADR-061 (track structure and set roles). ADR-062 is taken. So this is ADR-063.
- **Supersedes** ADR-018 for every write from release R2 on (§8):
  - ADR-018's matching stays only as the way to read legacy lines on a log that has not been compacted.
  - It is removed in R3.
- **Amends:**
  - ADR-004: projection provenance and retract matching.
  - ADR-020 §3, §5, §6: who a claim belongs to follows its meaning, not the writing tool, and `RetractSourceFacts` changes.
  - ADR-034 §4.3: `energy_sources()`.
  - ADR-035 §2.3–2.4: who owns a service fact.
  - ADR-053 S2: a retract matches on its JSON value only, once the log is compacted.
  - ADR-057: `GridMethod`, selectable grids, and the rule that rekordbox is master.
  - ADR-052 §5: the tag backfill.
  - ADR-046 S3b: the User guard.
  - ADR-017 §6.10: the exception for rewriting the log.
- **Revives** ADR-014 (merge by fold), on top of stainless's folding view.
- **Builds on:**
  - ADR-001, including its amendment of 2026-12-11;
  - ADR-021 (epochs), ADR-053 (tolerant readers), ADR-056 (tests prefer memory);
  - stainless-facts ADR-001, ADR-002, ADR-004, ADR-005, and ADR-007 decision 9 as reaffirmed on 2026-12-11 (johlrogge/stainless_facts#25).
- **Issues:** #203 (expose sources).
- **Amended by #250 C4 (rekordbox's cues become yours, docs/design/250-c4-adopt-cues.md), 2026-12-28:** §4.4, a named exception for adopted cues (built in S2).

## Context

- **MDMA's liveness rule today is ADR-018.** A Retract cancels the live assertions that have an equal value *and* the same source identity (tool plus origin kind). It is hand-written in three places:
  - `library_projection` (`provenance: Vec<(MusicValue, FactSource)>`, `remove_cancelled`);
  - `dedup::live_open_facts` (ADR-053 S2);
  - the service-fact fold (ADR-035 §2.4).
- **stainless-facts has one liveness rule** (its ADR-001).
  - Identity is (entity, value), and a Retract means "no longer true".
  - `LiveSet`, `LiveView`/`Folding`, `Pruner`/`PruneFile`, `AttributeIndex` and `ValueIndex` all use it.
  - MDMA asked for an opt-in retraction key scoped to the source (#25). The maintainer declined on 2026-12-11 and keeps the Datomic model. Provenance that matters is modelled as data: one attribute per source with a view that picks, or reified claim entities.
  - Putting `{source, value}` inside the value is no longer recommended upstream.
  - Logs written under source-scoped rules are migrated during a compaction: read them with a custom `Checkpointable` (`examples/scoped_liveness.rs`), write the still-live claims into a new stream, verify it, and swap it in.
- **If MDMA stays on ADR-018:**
  - every stainless structure disagrees with MDMA wherever a retract's source differs from the asserting source;
  - a prune would drop claims that MDMA considers live;
  - `AttributeIndex` and `ValueIndex` answer wrongly;
  - ADR-014 cannot use `Folding`;
  - three hand-written "what is live" folds remain.
- **Who claims what is product data, not just provenance.**
  - Priority 20: MDMA user edits win. A later rekordbox import never replaces a user-edited grid, cue or metadata value, and it reports "kept MDMA edit".
  - M3 states one precedence: user edits > rekordbox import > upload retags (ADR-046 S3b) > file tags at ingest (ADR-052). On 2026-12-11 Joakim put Bandcamp next to upload retags, with analysis (future) last.
  - ADR-057 keeps grids per method, with a selectable grid later.
  - #203 needs the source of the old value in the import report.
- **The current value today is the latest assert from any source** (`library_projection` folds Latest). A re-ingest or tag backfill that states a file tag again after a user edit shows the file tag again. Precedence cannot be expressed.
- **Source identity mixes two things:** the tool (which program) and the origin kind (what kind of claim).
  - The rekordbox import runs in two tools: mdma-cli, and mdma-usb on the node (ADR-057 release 2).
  - Tags extracted at ingest carry the requester's source, so an upload's file tags are `mdma`/`Upload`, the same identity S3b retags would use.

## Decision

### 1. Claims are attributes

1. **A claimant is a domain role, not a program.** `Claimant::{User, Rekordbox, Bandcamp, Retag, File, Analysis}` is library vocabulary in `music_facts`: a closed enum that only grows, like `Deck` (ADR-017 §5). A new claimant brings new tags, which ADR-053 readers tolerate.

   | Claimant | Meaning |
   |---|---|
   | `User` | edits made in MDMA (CLI, TUI, console; later offline replicas, ADR-016) |
   | `Rekordbox` | anything imported from rekordbox, XML or stick, from the laptop or the node (one source, ADR-057 amendment) |
   | `Bandcamp` | what mdma-bandcamp states about its purchases (today the tag values of a Bandcamp ingest, which a resync replaces) |
   | `Retag` | tags of a newer copy of a file, sent by upload (ADR-046 S3b) |
   | `File` | what the blob's own tags say (ADR-052), whoever asked for the ingest or backfill |
   | `Analysis` | MDMA's own analysis (M7), later |

2. **A claim family is an attribute that more than one claimant can state.** Each admitted (family, claimant) pair is one attribute, tagged `<Family>By<Claimant>`: `TitleByUser`, `BpmByRekordbox`, `MemoryCueByFile`, `EnergyByUser`, `BeatGridByAnalysis`.
   - **The value is unchanged.** `v` is the family's value exactly as today (`{"t":"BpmByRekordbox","v":12800}`). The value types and parsers are reused, and migration rewrites only `t`.
   - **No tag contains a dot.** Dotted tags remain service-owned kinds (ADR-053 §3).
   - **No collisions.** `<Family>By<Claimant>` collides with no existing tag. `EncodedBy` is not a family. Tags are decoded through one generated table and never by splitting the string.
   - **In Rust:** `MusicValue::Claim(Claim)`, with `Claim { by: Claimant, value: Claimed }` and `Claimed` an enum of the family values. Serde goes through the tag table.
   - **Invalid pairs cannot be built.** `Claim::new(by, value) -> Result<Claim, NotAdmitted>` checks `Family::admits(by)`, so a pair outside the table (for example `EnergyByFile`) cannot be built in-process. A line with such a tag reads as an unknown attribute.
   - **The fold key** for `LiveView` is `Kind::Claim(Family, Claimant)` or `Kind::Plain(..)`.

3. **The families** (the table in S0 is authoritative; it admits a claimant only where a writer exists or is planned):

   | Family | Claimants | Within one claimant | Across claimants |
   |---|---|---|---|
   | Title, Artist, Album, AlbumArtist, TrackNumber, DiscNumber, Year | User, Rekordbox, Bandcamp, Retag, File | Latest | Tiered |
   | Label, Comment, MainGenre, FullGenre, Isrc, RecordingYear, RecordingDate | User, Rekordbox, Retag, File | Latest | Tiered |
   | Bpm, Key | User, Rekordbox, Retag, File, Analysis | Latest | Tiered |
   | BeatGrid | User, Rekordbox, File (Serato, ADR-052 §3), Analysis | Latest | Tiered (later: the user's grid choice) |
   | MemoryCue | User, Rekordbox, File | Union | Tiered set |
   | StyleDescriptor | User, Rekordbox, Bandcamp, Retag, File | Union | Tiered set |
   | Role | User, Rekordbox (My Tags, ADR-061) | Union | Tiered set |
   | Energy | User, Rekordbox | Latest | Latest across claimants (ADR-034) |

4. **Plain attributes have a single possible claimant** and keep their tag:
   - FilePath, Format, AddedAt, the stream properties, AudioHash, PcmHash, CoverArt, CoverArtPath;
   - EncodedFrom, Replaces, Deleted, Purged, Bookmarked;
   - ItemId, Source, BandcampUrl, the Beatport ids and URLs, EncoderSoftware, EncodedBy;
   - FileTag (ADR-052).

   When a plain attribute gains a second claimant, it becomes a family. Its existing lines are read as `<Family>By<TheOneClaimant>` until the next compaction rewrites them.
5. **Plays and other events are not claims.** They have one writer, and their identity is in the value (ADR-017 `at`). They are never compacted to live sets.
6. **For service-owned kinds (ADR-035, ADR-053), the namespace is the claimant.** `bandcamp.*` belongs to Bandcamp by construction. The latest value wins per (subject, key), and a retract matches by JSON value. Unmapped rekordbox data (My Tags, ROADMAP M1) is `rekordbox.*`. When a family gains a rekordbox mapping, the data becomes a `…ByRekordbox` attribute instead.
7. **Reified claims only for open-ended claimants.** Some claimants are not known at build time: per-listener ratings in a party mode (ADR-017 §4), another node's users, an external catalogue per account. For those, a claim is an entity:
   - `claim:<ulid>`, with `ClaimOf(track)` as a component ref (stainless ADR-002, so purging the track cascades), `ClaimBy(principal)` and the family value.
   - None exists today. The first one gets its own ADR.
   - Never `{by, value}` inside a value.

### 2. One liveness rule

1. From R2 on, every write follows stainless ADR-001: identity is (entity, value). The tag is part of the value, so the claimant is part of identity through the attribute, not through the source.
2. **What a Retract means:**
   - on a claim attribute: "this claimant no longer claims this";
   - on a plain attribute: "no longer true".
3. **A replace within a claimant** is Retract(old) plus Assert(new) in one batch (stainless ADR-001 §3). A rekordbox import that brings a different grid writes `Retract BeatGridByRekordbox(old)` and `Assert BeatGridByRekordbox(new)`.
4. **ADR-018's #2 holds by construction:** an identical assertion from another claimant survives a retract, because different claimants are different attributes.
5. **Two tools that state the same claimant are one claimant.** This generalises ADR-018's "a new version of a source is not a different source".

### 3. Provenance is transaction metadata

1. Every line keeps its `FactSource { tool, version, origin }`, with the ADR-020 §4 wire shape unchanged. It records which program wrote the line, and which version of it.
2. Provenance is never identity. It is never matched and never decides a current value. The claimant is in the tag.
3. **The origin kind becomes informational.** Writers keep stamping it (it names the flow, such as `Upload` or `Rekordbox`), and the library still checks that it is non-empty. From R3 on, nothing reads it for meaning.

### 4. The current value is a view

1. **One function computes it.** It lives in `library_projection`, the single fold. For each (entity, family) it computes the current value from the live claims: `current(family, claims) -> Current { values, claimant, overridden: Vec<Claimant> }`.
2. **Within one claimant:**
   - scalars are Latest by (at, log order) (stainless LatestWins);
   - sets are Union.
3. **Across claimants:**
   - **Tiered** (the default). The tiers are User > Rekordbox > {Bandcamp, Retag} > File > Analysis. The current value comes from the highest tier that has a live claim. Within a tier of two claimants, the latest wins.
     - For a set family (cues, styles, roles), the whole set of the top tier wins. Tiers are never mixed, which extends ADR-057's "grids are never mixed" to cues and styles.
   - **Latest across claimants: Energy.** A rekordbox rating and an MDMA energy are both the user's, and ADR-034's three-way merge decides which is newer.
4. **Reconciled with existing rules:**
   - **Priority 20, "MDMA user edits win":** the User tier is on top.
     - A rekordbox import always writes its own claim. That is what rekordbox says, and it is needed for the next comparison, for #203 and for a later revert.
     - The import reports "kept MDMA edit" when a live User claim outranks it. It never skips a write to protect an edit.
     - **Exception: adopted cues (#250 C4, built in S2).** On a track whose cues the user adopted (a live `CuesAdopted`, ADR-059 §3), the import writes and retracts no cue claim of rekordbox's, and reports "kept MDMA cues". The adoption made the cues the user's and hid every other source's; MDMA's cues are what is exported, so a re-import of the stick MDMA wrote would otherwise state the user's own cues back as rekordbox claims. Rekordbox's claims from before the adoption stay in the log as the record of origin. Grids, BPM and key are not part of the exception.
   - **ADR-057 decisions 7 and 8 (rekordbox is master for BPM, key and grid):**
     - Within the Rekordbox claimant, the import being run replaces Rekordbox's earlier claim, compared at the incoming precision.
     - Over File and Analysis, rekordbox wins by tier.
     - "Only when no user edit" is the User tier.
   - **ADR-057 `GridMethod`:**
     - `method` stays in the BeatGrid value and says how a claimant obtained the grid: RekordboxStick or RekordboxXml within Rekordbox, later analysis algorithms within Analysis.
     - `GridMethod::User` and `GridMethod::Analysis` (ROADMAP M4, M7) are not added; they are the claimants `BeatGridByUser` and `BeatGridByAnalysis`.
     - "One latest grid per method" becomes "one live grid per claimant". Stick and XML grids compete within Rekordbox under decision 8.
   - **Selectable grids** (later): the user chooses a claimant, which overrides the tier for BeatGrid only (open question 4).
   - **ADR-034 energy:**
     - The outcomes are unchanged. "Take t" writes `EnergyByRekordbox`, and Latest across claimants shows it.
     - A clear retracts every live Energy claim on the track. `Family::Energy.attributes()` replaces `energy_sources()`.
   - **ADR-046 S3b:**
     - The User guard is no longer needed.
     - "Values the node has never held" becomes "values Retag does not already claim".
   - **ADR-052 §5 backfill:** it writes the File claims the file states that File does not already claim. "Only fill attributes with no live value from any source" is dropped, because precedence decides what shows.
5. **Revert and clear:**
   - **Revert to source** retracts the User claim, and the view falls back to the next tier.
   - **Clear** retracts every live claim of the family on the track. A source may claim it again later, as ADR-034 accepts for energy.
   - A durable "the user says none" would need a tombstone claim. Not now (open question 3).

### 5. Lifecycle on claims

1. **Bandcamp resync.** `RetractSourceFacts { item_id, source, attributes }` becomes `RetractClaims { item_id, claimant, families }`.
   - It retracts every live `<Family>By<Claimant>` value on the item's entities, with no source matching.
   - The family list stays in mdma-bandcamp (ADR-020 §5).
2. **Retracting an imported value.** `mdma fact retract --origin Rekordbox` (ADR-020 §6) becomes `--by rekordbox`, which names the claim attribute.
3. **Merge, replace and purge** retract every live value by its own (entity, value). This includes service kinds and unknown kinds (ADR-053 S2, without source matching).
4. **ADR-014 is revived on stainless `Folding` (stainless ADR-005).**
   - `Replaces` is an absorb ref.
   - The lineage rule is per attribute: scalars and sets Merge, identity attributes KeepTarget, Deleted Drop.
   - A retract is written per origin entity (stainless ADR-005 decision 2, `retract_folded`). This replaces ADR-014 §7's lineage search.
   - ADR-014 is revised before it is implemented; this ADR only makes it possible.

### 6. Readers before writers

1. **R1 readers decode both shapes:** legacy family tags (`Title`, `Bpm`, …) and claim tags. A given log holds one shape or the other, never both (§8).
2. **Legacy lines are read as claims.** A legacy line of a family is read as a claim through the mapping table (§7.2), applied to its `FactSource`. Legacy retracts match legacy asserts by ADR-018's rule.
3. **The precedence view applies to legacy logs from R1 on.** So the visible change happens at R1, and the compaction changes nothing that is shown.
4. **R1 runs old and new side by side.**
   - On each node it computes today's Latest-from-provenance view and the claim view.
   - It logs the tracks whose shown value differs, once per start, and counts them in status (`precedence_changes`).
   - So the visible effect of precedence is known before R2.

### 7. Migration by compaction

1. **Per log.** The owned `library` log comes first. Layer logs are compacted only if the report finds family tags in them; recordings hold service kinds only.
2. **Legacy mapping table** (claim families only; plain attributes keep their tag):

   | Tool / origin kind | Claimant |
   |---|---|
   | `mdma` / `User` | User |
   | `mdma` / `Rekordbox`, `mdma` / `RekordboxUsb` (before ADR-057's reversal) | Rekordbox |
   | `mdma` / `Upload` | File (S3b has not shipped; every Upload family line came from tag extraction at ingest) |
   | `mdma-bandcamp` / `Bandcamp`, `mdma-library` / `Bandcamp` (ADR-018 interim builds) | Bandcamp |
   | `mdma-library` / `FilesystemScan`, `mdma-library` / `Unknown`, `mdma-library` / `Beatport` | File |
   | any other identity on a family line | refuse, listing the identity and its count |

3. **The read.** A custom `Checkpointable`, `LegacyClaims`, follows `examples/scoped_liveness.rs`.
   - Its scope function is the mapping: a family line gets a claim key; a plain line gets (tag, source identity).
   - It keeps a `LiveSet` per (entity, key) with first, last and source, under ADR-018's rule.
   - It passes `projection_laws::check_laws`.
   - **Events are not folded.** `TrackStarted`, `TrackStopped`, `Played` and `Skipped` lines (and `PlayStarted`/`PlayStopped` if ADR-017 phase 3 has shipped) are copied verbatim, asserts and retracts, in order. ADR-017 §6's play rewrite may run in the same compaction, giving one rewrite and one epoch; decide at R2 (open question 5).
   - **`UserGridStep` lines are dropped** (ADR-059 §6). The compaction keeps only the live grid, so the undo history restarts there: the step marks have nothing left to mark, and the check leaves them out of the events it compares.
   - **Service kinds** are kept if live under the ADR-035/ADR-053 rule (JSON value plus source identity). A key that is live from two identities on one subject is reported, and both are kept.
   - **Lines that do not parse** are counted and not carried; they remain in the backup.
   - **An undotted unknown tag** (newer library vocabulary) makes the tool refuse, because the tool is older than the log.
4. **The write.** A new stream, `facts.jsonl.compacting`, in the same directory, written with `FactStreamWriter`.
   - For each live value it emits two asserts, F and L, as stainless `PruneFile` does (stainless ADR-004 §1). F is the first assert after the last cancelling retract, so `first.at` is exact. L is the latest assert by (at, log order). F may be L.
   - Family lines are re-tagged to `<Family>By<Claimant>` with `v` unchanged. Plain lines are copied verbatim, and so are events.
   - The output is a subsequence of the old log, in its original order, so timestamps stay monotonic (ADR-014, clock dependence).
   - It has no retract lines and no blank lines.
5. **The check** adapts `examples/differential_check.rs`. It compares `LegacyClaims` over the old log with a cold `Checkpointed<LiveView>` over the new stream, using the claim key as the fold key:
   - for each (entity, key): the live values, `first.at`, `last.at` and the last source are equal;
   - for each (entity, family): the precedence view is equal;
   - events form a byte-identical subsequence;
   - service kinds are equal;
   - the R1 `TrackInfo` projection is equal for every track, old log against new.

   On any difference the tool refuses, prints the first differences and keeps the old log.
6. **The swap** respects ADR-001 (sole writer; amendments of 2026-12-09 and 2026-12-11):
   1. Stop every service (ACID, library, playback, usb, bandcamp, console). The tool refuses while ACID answers on its socket, as ADR-017 §6.9 does.
   2. Back up `facts.jsonl` as `facts.jsonl.pre-063`, and keep it.
   3. Swap through the fact-store interface. A new `LogStore::replace_log(name, staged)`:
      - fsyncs the staged file and renames it over the log;
      - writes a new epoch (tmp plus rename);
      - deletes the log's stainless sidecars (`facts.jsonl.entities`, any value, attribute or `.proj.*` files).

      `fact_store_memory` implements the same operation, for tests (ADR-056).
   4. Start R2.
      - The library refolds from scratch. Today its cursor starts at None; with the pinned follow of ADR-001's 2026-12-11 amendment, a held position sees the new epoch and resets.
      - Replicas (`fact_replica`, the laptop CLI and TUI) see the new epoch, reset and fetch again (ADR-021).
   - **Idempotent.** A log with no legacy family lines and no retract lines is reported as already compacted.
   - **Rollback** means restoring the backup together with the previous release, and writing a new epoch (as ADR-017 §6.9).
7. **The tool.** A binary, `mdma-compact`, built from `fact_store_file`, `library_projection` (the mapping and the view) and stainless.
   - It changes ACID's on-disk format offline, with ACID stopped, through ACID's own fact-store component.
   - This amends ADR-017 §6.10's "the only time". Compaction is the sanctioned way to rewrite a log: offline, verified, backed up, with a new epoch.
8. **After R3**, later compactions are plain stainless `PruneFile` with a rule (`Retention::AllLines` for event attributes), swapped in through the same `replace_log`.

### 8. Releases

- **R1: readers** (S0–S3).
  - Ships to every node and every client: Joakim's laptop, the dudemusic node and its CLI.
  - The precedence view becomes visible. No writer changes.
  - Status gains `log_shape: legacy | claims` and `precedence_changes`.
  - Gate: every node and client is on R1 (as ADR-053 §8).
- **R2: writers and compaction** (S4–S5).
  - Per node: stop, compact, start R2. Stage2 first, then prod, then dudemusic.
  - Then the clients.
  - An R2 client facing a node with `log_shape: legacy` refuses to write claims and shows ADR-016 §5's upgrade message. So a log never holds both shapes.
- **R3: cleanup** (S6).
  - Remove ADR-018 matching, `provenance: Vec<(MusicValue, FactSource)>`, `same_source`, and legacy family reading everywhere except the compaction tool.
  - Only once every node reports `log_shape: claims`.

## Alternatives considered

- **Keep ADR-018 and read through a custom `Checkpointable` forever.** Rejected.
  - stainless's guide calls that a reader view for legacy data. `PruneFile`, `AttributeIndex`, `ValueIndex` and `Folding` would keep disagreeing with it, so there would be no prune and no valid indexes, and ADR-014 would stay hand-built.
  - Precedence stays inexpressible. Source identity is not the claimant: rekordbox comes from two tools, and upload ingest and S3b retags share one identity.
- **The source inside the value** (`Bpm { bpm, by }`). Rejected.
  - Upstream no longer recommends it: a claim entity squeezed into a value.
  - Every family's value would change, so the migration would rewrite `v`, and ADR-059's new formats would collide with it.
  - `AttributeIndex` could not answer "tracks with a user BPM", and the fold key could not set a rule per claimant without decoding the value.
- **Reified claim entities everywhere.** Rejected.
  - Each claim costs an entity, a ref and the value: about four lines instead of one, and every read must follow the ref.
  - MDMA's claimants are known at build time. Reified claims are kept for open-ended claimants (§1.7).
- **One attribute per tool** (`BpmByMdmaCli`). Rejected: the tool is provenance, and the rekordbox import runs in two tools.
- **A retraction key scoped to the source, upstream** (#25). Declined by the maintainer on 2026-12-11.
- **Precedence at write time** (the importer skips writes under a user edit). Rejected: it loses what rekordbox says (needed for the three-way comparison, #203 and a later revert), and every writer would re-implement precedence.
- **Append-only migration** (claim lines plus retracts of the legacy lines, no rewrite). Rejected: it doubles the family lines, and legacy readers would live forever, because the old retracts in the log need ADR-018's rule to mean anything.

## Consequences

- **One liveness rule for every log after R3.** That unlocks:
  - `LiveView` for liveness: clients with `Checkpointed` over their replica file, the library fed from IPC (ADR-001 amendment §5);
  - `Folding` with absorb edges for ADR-014's `Replaces` merges;
  - `PruneFile` for later compactions;
  - valid `EntityIndex`, `AttributeIndex` and `ValueIndex`. "Tracks with a user grid" is `entities_with("BeatGridByUser")`.
- **Precedence is visible from R1.** Some tracks show a different value. R1's side-by-side report lists them before R2.
- **Vocabulary grows by table rows, not hand-written variants.** About 100 claim tags, generated from one table.
- **The log shrinks at compaction.** Dead history, retracts and redundant asserts go. Line positions change, the epoch changes, and every replica fetches again once. Retracted history survives only in the backup.
- **`first.at` is exact (the F line),** so #203 can say "since".
- **ADR-020's library stays source-agnostic.** The library matches no source strings; claimants are vocabulary, like attribute names.
- **A Bandcamp ingest must say its tags are Bandcamp's claims.** `IngestFile` gains `tags_by: TagClaimant { File (default), Bandcamp }` (open question 1).
- **ADR-059 (musical time) must build on claim tags:**
  - It settles the value formats of Bpm, BeatGrid and MemoryCue (micro-BPM, beat-anchored cues) before S0 freezes the claim tags. The compaction then converts hundredths to micro-BPM once and exactly (×10⁴ in `v`). Otherwise ADR-059 needs a tolerant value format.
  - A beat-anchored cue resolves against a grid. ADR-059 decides whether a cue claim anchors to the grid the view shows, or to its own claimant's grid. Recommended: the grid the view shows (M2, "a grid change moves the cues"), with exports converting at that grid.
  - Resolved by ADR-059 §3: an imported cue resolves through its own claimant's grid.
  - `GridMethod::User` and `GridMethod::Analysis` are claimants (§4.4).
- **#203 exposes claims.**
  - `TrackClaims { family → [ClaimView { claimant, values, first_at, last_at, tool, version }], current, overridden }`, from the one view.
  - The import report's "old value's source" is the claimant of the current value.
  - It builds on R1's view, never on `FactSource` matching.
- **ADR-016 offline edits:** a replica's User claims merge without matching source identities across versions.

## Test plan

Memory first (ADR-056); a tempdir only for `fact_store_file`.

- **`music_facts`:**
  - every admitted (family, claimant) tag round-trips, with `v` byte-identical to the legacy value;
  - `admits` is an exhaustive `match`;
  - a pair that is not admitted decodes as unknown;
  - no tag contains a dot or collides with a plain tag.
- **Precedence** (rstest table):
  - User over Rekordbox; Rekordbox over File; Bandcamp against Retag is latest; Analysis last;
  - a set family takes the whole top-tier set;
  - Energy is latest across claimants;
  - revert (retracting the User claim) falls back; clear retracts all.
- **The view:** over a `LiveView` it equals the view over a naive `LiveSet` fold of an `OpenFact` reader, at any split point (`check_laws`).
- **Legacy mapping:**
  - every identity in ADR-018's stage2 table maps; an unmapped identity refuses;
  - `mdma`/`Upload` maps to File.
- **`LegacyClaims`:**
  - `check_laws` holds;
  - the cases of `scoped_liveness.rs`: a retract by another scope cancels nothing; a retract of nothing is a no-op; an unknown attribute; a torn last line.
- **Compaction** (property over generated legacy logs: families from several sources, retracts across sources, re-asserts, plays, service kinds, lines that do not parse):
  - the old view equals the new view, including first, last and source;
  - events are a byte-identical subsequence;
  - the output has no retracts, no blank lines and monotonic timestamps;
  - compacting the output changes nothing;
  - it refuses an undotted unknown tag and an unmapped identity.
- **`replace_log`** (memory and file stores): new epoch, sidecars gone, backup kept; the tool refuses while ACID answers.
- **Follow:** a held position across `replace_log` resets once (`fact_replica` and the library's pinned catch-up).
- **Lifecycle:**
  - `RetractClaims` touches only its claimant;
  - merge and purge retract every live value, service and unknown kinds included;
  - a rekordbox import over a user edit writes its claim and reports "kept MDMA edit";
  - the ADR-034 decision table gives the same outcomes.
- **Ordering:** an R2 client against a legacy-shaped node refuses with the upgrade message.
- **Hardware:** the dry run and the check on copies of the stage2 and prod logs; the real run on stage2 first.

## Slices

- **S0, vocabulary (`music_facts`):** `Claimant`, `Family`, `Claimed`, the tag table, `admits`, the fold key. Waits for ADR-059's decision on value formats.
- **S1, the view (`library_projection`):** the per-family rules, precedence, `Current` with `overridden`. `TrackInfo` is built from it.
- **S2, legacy reading:**
  - the mapping table, and legacy family lines read as claims;
  - the side-by-side report and status (`log_shape`, `precedence_changes`);
  - `mdma library claims report`, a dry run of the compaction: counts per mapping, refusals, changes to what is shown, and blank lines and torn tails (for ADR-001's 2026-12-11 amendment §3).
- **S3, lifecycle and protocol:** `RetractClaims`, `--by`, a read-only claims answer for #203.
- **Release R1.**
- **S4, writers:**
  - user edits (console energy, `mdma fact`);
  - the rekordbox import (CLI and mdma-usb);
  - tag extraction at ingest (File or Bandcamp);
  - energy clear by family;
  - S3b on claims;
  - the R2 client's check for a compacted node.
- **S5, compaction:** `LegacyClaims`, the writer, the check, `LogStore::replace_log` (both stores), `mdma-compact`, a runbook.
- **Release R2:** compact per node, then the clients.
- **S6, R3 cleanup.** Adopting `LiveView`/`Folding` in the projection and revising ADR-014 get their own plan.

## Open questions (proposed defaults)

1. **Bandcamp ingest tags.** Keep a Bandcamp claimant (proposed: it matches Joakim's tier and keeps the resync), or collapse it into File? With File, a re-download is a new blob, its claims follow the merge head, and a resync is only a re-download.
2. **Analysis against File for BPM, key and grid.** Joakim's order puts analysis last, though file-tag BPMs are often whole numbers. Proposed: keep it last and revisit with M7's measurements.
3. **A durable "the user says none"** (a tombstone claim). Proposed: not now.
4. **The grid choice** (`GridChoiceByUser(Claimant)`). Proposed: decided when selection is built.
5. **ADR-017's play rewrite in the same compaction.** Proposed: decide at R2, depending on whether ADR-017 phase 3 is ready.

## Related

ADR-001, ADR-004, ADR-014, ADR-016, ADR-017, ADR-018 (superseded for writes), ADR-020, ADR-021, ADR-034, ADR-035, ADR-046, ADR-052, ADR-053, ADR-056, ADR-057, [ADR-059](059-musical-time.md), #203. stainless-facts ADR-001, ADR-002, ADR-004, ADR-005, ADR-007 (decision 9, reaffirmed 2026-12-11, #25); `docs/guides/adoption.md`; `examples/scoped_liveness.rs`, `examples/differential_check.rs`.
