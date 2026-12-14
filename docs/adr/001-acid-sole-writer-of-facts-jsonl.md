# ADR-001: ACID is the sole writer and source of truth for facts.jsonl

## Status
Accepted — v0.16.0. Amended 2026-12-09 (log identity behind fact-store) 2026-12-11 (sidecars, cursors, line numbering, pinned follow) and 2026-12-11 (b) (the fact clock is monotonic per log).

## Decision

**ACID is the sole writer and authoritative source of truth for `facts.jsonl`.**

Concretely:

1. No service other than ACID writes to `facts.jsonl`. Ever.
2. No service reads `facts.jsonl` directly from disk. Facts are obtained
   only via ACID's IPC stream.
3. Services that need to mutate facts (e.g. library retractions) must do so
   through an ACID-side write API. Direct file mutation by another service
   is a violation, not an optimisation.
4. ACID owns the on-disk format. Consumers depend on the IPC contract, not
   on file layout.

## Why

Facts about the music library — track metadata, content hashes, retractions,
event timestamps — live in `facts.jsonl`. The ACID service
(`components/acid_service/`) owns this file and exposes facts to other services
over IPC. ACID has two interchangeable backends selected at build time via
polylith profiles: `fact_store_memory` (dev) and `fact_store_file` (production).

In practice, the boundary has leaked. The library service has historically:

- read `facts.jsonl` directly from disk in several code paths
  (`service.rs:1237`, `1610`, `1640`, plus others), and
- written `facts.jsonl` directly for retractions
  (`service.rs:1283`, `1327`).

Version 0.15.5 fixed an acute symptom of this leak. The library was persisting
a "last-seen cursor" to disk, then on restart asking ACID for facts *after*
that cursor. ACID returned zero (the cursor was stale or the in-memory store
was empty in that environment), so the library silently fell back to reading
`facts.jsonl` from disk and reconstructed its world from there. The system
appeared healthy. Output looked correct. ACID was bypassed entirely.

This is the worst class of bug: a silent fallback that produces plausible
results while the real contract is broken. It hides the failure of one
component behind the back-channel access of another, and it makes the
"shared file" a de-facto coordination point that no one designed and no
one owns.

The 0.15.5 hotfix removed the read-side fallback in the bootstrap path: the
library now reads every fact from ACID on startup, or fails loudly. The other
direct-file accesses remain and are tracked under task #71.

This ADR locks the principle so #71 has a north star and so future code does
not drift back into bypass territory.

## Alternatives considered

- **Status quo (multiple readers/writers of `facts.jsonl`)** — produced
  the 0.15.5 charade. Rejected.
- **ACID-preferred with file fallback** — same failure mode as status quo.
  Hides bugs by design. Rejected.
- **Move `facts.jsonl` ownership to the library, ACID becomes a cache** —
  inverts the dependency; ACID's value is precisely that it owns the
  authoritative log. Rejected.

## Consequences

### Positive

- **Loud failure replaces silent partial state.** Every service restart
  either succeeds (ACID had the data, the service received it) or fails
  visibly (ACID was unreachable or empty). No more "looks like it works"
  while the data path is broken.
- **ACID's on-disk format is free to evolve.** As long as the IPC contract
  is stable, ACID can change file structure, add indexing, switch encoding,
  or split into multiple files without coordinating with consumers.
- **Aggregate-persistence-per-service becomes the natural pattern.** The
  intended future architecture — each service persists its own dense
  aggregate and asks ACID only for deltas since a cursor — falls out of
  this rule cleanly. It is no longer a workaround for "expensive bootstrap";
  it is the design. The cursor is meaningful precisely because ACID is the
  sole authority on what comes after it.
- **One owner, one invariant.** Concurrency, crash safety, and durability
  of `facts.jsonl` are ACID's problem. No other service has to reason about
  them.

### Negative

- **Bootstrap cost scales with fact count.** Every library restart re-reads
  every fact from ACID over IPC. At 10k+ facts this becomes noticeable; at
  much larger scales it becomes painful. Mitigation: the
  aggregate-persistence-per-service work (follow-up task) lets services
  persist a dense local view and ask ACID only for the tail since a cursor.
  This ADR is what makes that mitigation safe: the cursor is meaningful
  only because no one else writes the file.

## Implementation Plan

- **~~Task #71~~** — COMPLETE (v0.16.0). All six direct read sites and two
  direct write sites in `service.rs` removed. New ACID protocol operations
  (`RetractFacts`, `ReadEntity`, `RetractOk`, `EntityFacts`) added.
  `facts.jsonl` is now opened by exactly one process: ACID.
- **Follow-up: aggregate persistence per service.** Each service persists
  its own aggregate plus the cursor of the last fact it consumed. On
  restart, the service loads its aggregate locally and asks ACID for facts
  since the cursor. This makes restart cost proportional to deltas, not
  to total fact count.

## Amendment, 2026-12-09: log identity lives behind `fact-store`

ADR-056 slice 6. ACID itself no longer touches the disk for log identity.
`acid_service` used to write `facts.epoch` (tmp file + rename, seeded from
`/dev/urandom`) and decide whether a named log exists by checking for the
directory `layers/<name>/`. Both now belong to the `fact-store` interface, which
both implementations expose as `LogStore` (`new`, `create_log`, `log_exists`,
`open_log`) and `FactStorage::epoch`:

- `fact_store_file` (production) keeps the files, the tmp+rename write, the
  `/dev/urandom` seed and the `layers/<name>/` layout exactly as they were, so
  existing nodes need no migration.
- `fact_store_memory` (dev, tests) keeps the epochs and the set of logs in memory.

Under the memory profile a restart now gets a new epoch (it used to keep the
file's). That is an improvement: a replica detects the reset and re-reads
(ADR-021). The memory store's epoch is not for production identity.

`acid_service` serves whatever `LogStore` it is given (`start_with_store`; `start`
builds one over the metadata dir) and makes no `std::fs` calls. This is an
interface change, not a change of the rule: ACID is still the sole writer, and the
file layout is still ACID's to own (decision 4), now through its fact store.

## Amendment, 2026-12-11: sidecar indexes, positioned cursors, one line numbering, and the library follows its own log pinned

### Context

- **The file store pays for the whole log on every read.**
  - `read_entity` scans the whole file on every call (`fact_store_file/src/storage.rs:255-270`).
  - `read_stream` skips N lines on every page (`.lines().skip(after_line)`, `storage.rs:209-215`).
  - So a per-entity read, and reading the tail of a long log, cost as much as the whole log.
- **stainless-facts 0.7 offers the fixes:**
  - `EntityIndex`, an entity-to-positions sidecar, `<stream>.entities` (stainless ADR-003);
  - reads from a byte position (`StreamPosition`, `read_lines_at`).
- **Decision 4 already allows ACID to add indexing.** This amendment says how, and what stays private.
- **The two readers count lines differently.**
  - The file store counts with `BufRead::lines()`: a blank line counts, and a trailing line without `\n` is returned as a line.
  - stainless `read_lines_at` skips blank lines and leaves a torn tail unread.
  - Pins (`LinePin { line, sha256 }`) and `line:N` cursors depend on the count.
- **The library follows its two logs differently.**
  - The owned log: `catch_up_with` (`components/library_service/src/service.rs:1958`) reads with `read_stream(cursor, PAGE_SIZE)`. The cursor is an unpinned `line:N` in memory, with no epoch check.
  - The recordings log: `catch_up_recordings` (`service.rs:2654`) uses `acid_client::follow` with a `LogPosition` and a pin.

### Decision

1. **Sidecars are ACID's private cache.**
   - `fact_store_file` may keep stainless sidecars next to each log it owns:
     - `facts.jsonl.entities` (`EntityIndex`) for `ReadEntity`;
     - later the attribute and value indexes, and a line-to-position index;
     - the same under `layers/<name>/`.
   - **Only the fact store opens them.** Decision 2 covers them as it covers the log. No other process reads or writes them, and the library never reads `facts.jsonl` or any sidecar.
   - **They are derived and disposable.**
     - They are rebuilt when stainless reports them stale: truncated, replaced, or a header or decode version that does not match.
     - They are deleted by `LogStore::replace_log` on an epoch change (ADR-063 §7.6), and when a log is restored from backup.
     - Deleting them is always safe.
   - **One path.** Every `ReadEntity` goes through the index (`update`, then a read at its positions). A stale index is rebuilt on that path, and an I/O error fails the request loudly. There is no fallback branch that scans, consistent with this ADR's no-fallback rule.
   - **The answer does not change.** `ReadEntity` still returns raw lines in log order, exactly what the scan returned.
   - `fact_store_memory` needs no sidecars and answers the same contract.
2. **Cursors may carry a position.**
   - The cursor stays opaque. ACID may return `line:N@P`, where P is the `StreamPosition` (byte offset) of line N in the current epoch. A read with `@P` seeks to P instead of counting N lines.
   - **The client contract does not change.**
     - `line:N` stays valid. It is what `follow` sends, because `LogPosition` builds its cursor from its line count.
     - Pins stay `LinePin { line, sha256 }`. The client keeps a line count, a pin and an epoch.
   - **ACID checks P.** P must be a line start within the file. On a pinned read, the line that ends at P must be the pinned line. If either check fails, the read answers `Diverged`, so `follow` resets once. It never silently rescans or guesses.
   - **P is valid only in the epoch it was issued in.** A new epoch already resets the follower.
   - **Ordering.** `offset_from_cursor` must accept `line:N@P` (reading N) in ACID and every client one release before ACID emits `@P`. Today's parser returns None for it.
   - **Later:** `LogPosition` may keep the last cursor ACID returned and send it back, pinned, to gain the seek. Until then ACID may remember the last (N, P) per log, so it can serve `line:N` without counting.
3. **One line numbering: stainless's.**
   - **What a line is.** A line is a complete, non-blank line. Blank lines are not lines, and a torn tail is not served until its newline is written. Line numbers, pins, cursors and sidecars all use this definition.
   - **It closes a latent hazard.** If a read races an append, today's reader can serve a half-written line. The client counts it as unparseable and moves past it, so that fact is lost for that reader.
   - **It renumbers the lines after the first blank line.** On the first start of the release that adopts it, if the log contains a blank line, the fact store writes a new epoch once. Every follower then resets cleanly instead of relying on pins. A log without blank lines keeps its epoch; that includes every log ADR-063's compaction wrote.
   - **Measure first.** Count blank lines and torn tails in the stage2 and prod logs; ADR-063 S2's report does this.
   - ACID's writer (`FactStreamWriter`) never writes blank lines.
4. **The library follows its own log pinned, before any persistence.**
   - **Today's unpinned cursor is safe only by accident.** The cursor starts at None at every library start, and every log rewrite so far happened with the library stopped (ADR-017 §6.9).
   - **It breaks as soon as the library persists a cursor or an aggregate, or an epoch changes while the library runs** (a restore, or the renumbering in §3). An unpinned `line:N` then reads from the wrong line of a different log. That is silent partial state, the 0.15.5 bug class this ADR exists to prevent.
   - **Decision:** the owned-log catch-up uses the same `follow` loop as the recordings log.
     - A `LogPosition` replaces `cursor: Mutex<Option<String>>`.
     - The `LogSink`'s `reset` clears the tracks, the index, `fact_index` and the counters (a full refold). Its `append` applies the lines through the existing `apply_stream_lines`, and `drop_non_live` still runs once after the follow.
     - `Unversioned` and `Unstable` are loud errors, as for recordings.
     - One loop for every log the library follows.
   - **It lands before** aggregate persistence, before ACID emits `@P` (§2), before the renumbering (§3), and before ADR-063's R2.
5. **A service that persists a fold keeps it with itself** (the follow-up in this ADR's Implementation Plan).
   - It saves the fold in its own state directory, with the `LogPosition` it reached (epoch, lines, pin), and resumes through `follow`. A new epoch or a diverged pin resets the fold.
   - It may serialize a stainless `LiveView` or `Folding` that it feeds from IPC pages.
   - It never uses stainless's file-based `Checkpointed::open_or_build` on ACID's log. It never places files next to the log: `facts.jsonl.proj.*` would be a second writer in ACID's directory.
   - Clients with a file replica (`fact_replica`, ADR-021) own that copy, and may use `Checkpointed` and sidecars on it.

### Consequences

- `ReadEntity` costs what the entity's lines cost, and reading the tail costs what the tail costs.
- **The first start after the upgrade builds the sidecars.** Measure it on the Pi with stainless's `bench_bootstrap` against a copy of the prod log, with `--dir` on the NVMe. On the reference laptop, the entities sidecar was about 10% of the log (462 KiB against 4.4 MiB), built in 18 ms.
- **Decision 4 holds.** The format gained files, but the IPC contract did not change: the cursor is still opaque, and `line:N` plus pins are still accepted.
- **Decisions 1 and 2 hold.** ACID is still the only process that opens `facts.jsonl` or anything next to it while it runs. ADR-063's compaction is offline, with ACID stopped, and goes through the fact store's `replace_log`.

### Tests (`fact_store_contract`, memory first, ADR-056)

- For every entity of a fixture log, `ReadEntity` through the index equals the scan.
- A cursor with and without `@P` returns the same lines.
- An invalid P answers `Diverged`. A P from another epoch is ignored.
- Blank lines are not counted.
- A torn tail is not served, and is served once its newline is written.
- `replace_log` deletes the sidecars and writes a new epoch.
- The library's owned-log catch-up resets its projection exactly once when the epoch changes.
- Two followers, one sending `line:N` and one `line:N@P`, end with the same projection.

## Amendment, 2026-12-11 (b): ACID's fact clock is monotonic per log

### Context

- **A Pi that writes before its clock is set stamps facts with 1970.**
  - ACID stamped every batch with the wall clock (`Utc::now()`), and nothing checked the order.
  - The prod log has one such line: `1970-01-01T00:09:50Z` after a 2026-03-06 line (GitHub issue #218).
- **Stamps are meant to order the log.** Folds such as latest-wins read them, so a stamp that goes backwards can let an older fact win.

### Decision

1. **A batch is stamped after the log's last line.**
   - `at = max(now, last + 1 ns)`, where `last` is the stamp of the log's last complete line.
   - The stamps of successive batches are strictly increasing. They never tie, and never go back, whatever the wall clock does.
   - One batch keeps one shared stamp.
2. **The last line is the rule.**
   - The fact store reads `last` when it opens the log (the last complete, non-blank line; a torn tail is not a line) and keeps it under the writer's lock. The file store reads the end of the file backwards until the start of that line, so a line of any length is found and the log is never scanned.
   - A batch advances the kept stamp before it is written.
   - A log without a last line, or whose last line has no stamp, has no floor: the wall clock is used.
3. **A clock behind the log is logged.** When `now < last`, ACID logs a warning with the gap in seconds. It does not refuse the write.
4. **One rule, one place.** `acid_protocol::next_stamp` holds the rule. Every `fact-store` implementation uses it, with a clock that can be injected (`LogStore::temporary_with_clock`), and `fact_store_contract` states it: a clock that steps backwards still gives strictly increasing batch stamps, a batch shares one stamp, a log opened again continues from its last line, and a log with a backwards line is continued after its last line.
5. **Existing logs are not rewritten, and reading is unchanged.**
   - **Legacy limitation.** The floor is the last line only. A stamp further up the log that is ahead of the last line is not seen.
   - The prod log has one such line, the 1970 one. If it stays in the middle of the log, nothing changes for it. If it ever becomes the last line, the next batch is stamped `max(now, 1970 + 1 ns)`, which is the wall clock whenever it is set.
6. **A `replace_log` resets the kept stamp** together with the sidecars (decision 1 of the amendment above): both are caches of the file's content.

### Consequences

- Stamps written from now on never go backwards in a log. The clock can still be wrong in the other direction (set far ahead); the stamps then stay ahead of real time until it catches up. The warning is the operator's signal for a clock that is behind.
- Opening a log reads its last line once.

## Counter-examples (what this ADR does NOT propose)

- **Not a "shared file" with cooperative multi-writer protocols.** We are
  not adding file locks, sequence tokens, or write-coordination logic
  between services. There is one writer. Period.
- **Not "ACID is preferred but file access is allowed in a pinch."** There
  is no fallback. A service that cannot reach ACID fails. A silent fallback
  is the bug this ADR exists to prevent.
- **Not "the library may read directly for performance."** Performance
  concerns are addressed by aggregate persistence and cursor-based deltas,
  not by reaching around ACID.
