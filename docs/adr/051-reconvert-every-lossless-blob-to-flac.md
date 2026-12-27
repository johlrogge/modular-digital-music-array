# ADR-051: `mdma library reconvert`: every lossless blob is stored as FLAC

## Status

Proposed, 2026-12-07. Joakim decided: "Everything lossless should be stored as FLAC." Also decided the same night: the AIFF/WAV is deleted after a verified reconvert, and `dedup --deep` runs reconvert by default.

- **Builds on:** ADR-004, ADR-011, ADR-013 (incl. the 2026-12-07 amendment: identity worker, `retire_gate`, unfinished merges), ADR-037 (incl. the 2026-12-07 amendment: WAV at ingest), ADR-050.

## Context

- At ingest, AIFF and (since the ADR-037 amendment) WAV are converted and verified. A refusal is final at ingest: the blob stays AIFF/WAV. Six AIFFs on stage2 were refused by the TXXX BPM bug, which is now fixed, and they are still AIFF.
- There is no path that converts an already stored blob.

## Decision

1. **One policy predicate.** `AudioFormat::stores_as_flac()` (AIFF, WAV) decides what ingest, startup recovery and reconvert convert. Nothing else checks formats.
2. **What a run plans:** every live, not soft-deleted, owned-layer track whose live `Format` satisfies `stores_as_flac()`. Recordings-layer WAV parts are excluded (ADR-039).
   - A blob refused before by the same `flac` version and encoder version is skipped unless `--retry-refused` is given.
   - Refusals are remembered in node-local state, `staging/reconvert/refused/<hex>.json` (reason, flac version, mdma version). Not a fact, so no wire change.
3. **The lane.** Reconvert items run on the identity worker's single lane (ADR-013 amendment §1): ingest items first, nice 19 and idle IO, the duty-cycle sleep that follows playback, waiting while the conversion worker holds an ingest job. The encoder's `CpuBudget` uses the same playback probe (`Quiet` while playing, `Full` when idle). A run is not resumed at startup; running it again resumes, because the plan only holds blobs that are still non-FLAC.
4. **One item, in crash-safe order.**
   1. If a live entity F already carries `EncodedFrom(T)`, skip to step 5 (resume).
   2. `Encoder::encode(blob(T), staging)`. A refusal is recorded (2) and counted as `refused`. An environment error is counted as `failed` with `last_error` and retried on the next run.
   3. Rename the verified FLAC to `blobs/<hh>/<F hex>.flac`.
   4. Queue F as an identity item so the uniform path computes F's AudioHash and triggers the self-heal.
   5. Under `retire_gate`, re-check that T is live, not retired and still non-FLAC. Write **one batch** on F (source tool `mdma-reconvert`): F's file facts (`FilePath` as the store path per ADR-050, `Format(Flac)`, size, bitrate, stream properties, `DurationMs`, `HasAlbumArt`), `PcmHash` (from `Verified`), `EncodedFrom(T)`, `Replaces(T)` plus T's inherited `Replaces`, and the carried facts (5). Then retract T's facts, rewrite playlists from T to F, and catch up the projection (ADR-011).
   6. **Delete T's blob** (Joakim decided): check 5.3 proves the FLAC rebuilds T byte for byte from its foreign block, and saving space is the point.
   - Because `Replaces(T)` is in the first batch, T is retired at once and joins no dedup group, so the self-heal can't pick the AIFF as winner even though it holds the ItemId.
   - A crash between the batch and the retract is an unfinished merge into F, finished by `dedup --apply` or by the next reconvert through step 1.
5. **What is carried (`MergePolicy::Reconvert`, through the same `merge_into` / `plan_carry` as dedup).**
   - F writes **no tag facts, no name facts and no `AddedAt`** of its own. Everything else comes through the ADR-013 carry with original sources, so the track does not resurface in "recently added" and user edits keep their values.
   - Two differences from a dedup merge, because F is T's own content re-encoded: `Source` is carried, and `EncoderSoftware` / `EncodedBy` are carried.
   - Plays and the cover follow `Replaces` as today.
6. **Orphan cleanup.** `cleanup_merge_orphans` also accepts `Replaces` sourced from `mdma-reconvert`, deleting an orphan blob only when the head of the chain carries `EncodedFrom(orphan)`.
7. **Protocol, wire-compatible.** `IdentityBackfillScope.include_reconvert` and `include_refused` (serde default); `IdentityBackfillProgress` gains `converted` and `refused` (serde default). An older node echoes a scope without the flag, and the CLI says "this node cannot reconvert; update it". No new requests and no new `MusicValue`.
8. **CLI.** *Amended by ADR-074 (2026-12-27, Joakim, Ludwig 1479): `dedup --deep` does not reconvert ("deduping is not the same as recompressing"); when duplicates differ in format, the FLAC copy may be preselected as the one to keep. The `dedup --deep` bullet below no longer holds.*
   - `mdma library reconvert [--retry-refused]` starts the run and follows `GetIdentityBackfillStatus`. Ctrl-C stops following only; cancel with `mdma library identity cancel`. The summary lists converted, refused grouped by reason (AIFF-C under libFLAC 1.5.0 named explicitly), failed, and space freed.
   - **`dedup --deep` includes reconvert by default** (Joakim decided), with `--no-reconvert` to skip it. It plans reconvert items for AIFF/WAV blobs (the encoder computes the source's PcmHash anyway) and PcmHash items for the rest, then scans and applies.

## Why

- One encoder, one acceptance rule, one merge primitive and one lane: no second conversion path.
- Writing no fresh tag facts on F makes reconvert safe under today's latest-wins, before the ADR-013 precedence amendment.

## Consequences

- About 10–15 s per 6-minute 24-bit track on a Pi, at idle priority, slower while playing.
- AIFF-C stays AIFF until a libFLAC handles it; then `--retry-refused` converts it with no code change.
