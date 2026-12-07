# ADR-050: FilePath names the stored blob; OriginalPath records where the file came from

## Status

Proposed, 2026-12-07 (Joakim decided the direction).

- **Builds on:** ADR-003 (ContentHash entity key), ADR-004 (FactAggregator; redeploy together on `MusicValue` changes), ADR-013 (merge carry rules), ADR-030 (one projection on node, stub and replica), ADR-037 (conversion, staging).
- **Related:** ADR-013 amendment 2026-12-07 (purchases absorb copies without an ItemId, which makes the upload's original name worth keeping).

## Context

- **FilePath records the path the ingest was given**: an absolute inbox path, or for a conversion the staging FLAC (`file_facts`, `components/library_ingestion/src/fact_generator.rs`). After ingest that file is gone. The fact names neither where the file lives nor, for conversions, what the user gave.
- **The blob path is derived from FilePath's extension.** `blob_path_for` (`components/library_projection/src/lib.rs`) builds `blobs/<hh>/<hex>.<FilePath ext>`, both while applying FilePath and in the bulk post-pass (`derive_blob_path_if_needed`).
- **The blob is named differently.** `ExtractedTrack::import` (`library_ingestion/src/pipeline.rs`) names it with the canonical extension of the detected format (`AudioFormat::extension`). The two disagree when the source's extension is not canonical:
  - `.aif`, for an AIFF stored as an AIFF blob after a refused conversion;
  - upper case, like `.FLAC`;
  - a file whose content was sniffed as another format.

  The projection then points at a file that does not exist: no playback, no export, no waveform.
- `Format` is written at ingest (and backfilled at startup) but ignored by the projection.
- No code reads FilePath as "where the user's file was". The CLI `fact` listing shows it; the console does not read it.

## Decision

1. **`FilePath` is where the file is.** Its value is the blob's path relative to the music directory, exactly as stored: `blobs/<hh>/<hex>.<ext>`.
   - Ingest writes it after the blob rename, from the path the rename used. It is never computed separately.
   - A conversion writes the FLAC blob's path, or the AIFF blob's on refusal.
   - Its projection rules are unchanged: not in provenance, latest wins, and a retract of the current value clears it.
2. **New fact `OriginalPath(PathBuf)`.** It is the path of the file the ingest was asked to take, as the library saw it. Examples:
   - `/music/inbox/usb/<id>/Album/01 Track.aiff`;
   - for a conversion, the source AIFF, never the staging FLAC;
   - for a client ingest, the path the client named.

   Its rules:
   - Library source, like the other file facts. Written once per stored ingest, not on duplicate ingests.
   - Tracked in provenance and **multi-valued, united on merge** (ADR-013 `CarryRule::Union`), like `EncodedFrom`: it names a source, not the winner's file. When a purchase absorbs an upload, the upload's name stays known.
   - Read from provenance (`IndexedTrackInfo::original_paths()`); it gets no field of its own.
   - Name facts still come from the source file's name (ADR-037 §4).
3. **Blob path derivation.** One function in `library_projection`, so node, stub and replica agree.
   1. If FilePath is a store path of this entity, it is the blob path. A store path is relative, `blobs/<hh>/<hex>.<ext>`, where `<hex>` is the entity key without `sha256:` (compared case-insensitively) and `<hh>` is its first two characters.
   2. Otherwise (a legacy value) the blob path is `blobs/<hh>/<hex>.<ext>`, where `<ext>` is chosen in this order:
      - the canonical extension of the live `Format` (new `MusicFormat::extension`, equal to the `AudioFormat::extension` that import uses);
      - else FilePath's extension mapped to its format's canonical one (case-insensitive, `aif` → `aiff`);
      - else none, as today.
   3. With no live FilePath there is no blob path (unchanged).
   4. **Order-independent.** `Format` is kept in the projection. The blob path is recomputed whenever FilePath or Format is asserted or retracted, and again in the post-pass. ADR-004's three-path equivalence test covers Format before and after FilePath.
4. **Existing facts stay readable.** Nothing is rewritten by default, and rule 3.2 is permanent: old fact logs, replicas and archived entities need it. Readers that predate this ADR derive the same blob path from a new FilePath value, since its extension is the canonical one.
5. **Optional path backfill.** `IdentityBackfillScope.include_paths` (`serde(default)`, like `include_duration`) and `mdma library identity backfill --paths`.
   - It covers each live track whose FilePath is not a store path. If the derived blob exists, it asserts `FilePath(<store path>)` and `OriginalPath(<old FilePath value>)` through the identity worker's re-check under `retire_gate`.
   - If the blob is missing, it writes nothing and reports the track, counted as failed with `last_error`, and logs it.
   - It doubles as the proof that rule 3.2 finds every legacy blob. Run it once per node after the release.
6. **Lockstep release (ADR-004).** `OriginalPath` is a new `MusicValue` variant and `MusicValue` has no `#[serde(other)]`, so older decoders fail on it.
   - Release together every binary that decodes facts: library, gateway, console, CLI (including its replica, ADR-021 and ADR-030), and any other binary that decodes `MusicValue` (bandcamp, usb, tui).
   - Update the CLI on client machines at the same time: Joakim's laptop, and the beta tester's if it has one.
   - The FilePath change on its own is wire-compatible. The ADR-013 2026-12-07 work has no wire change and may ship in an earlier release.

## Why

- One fact, one meaning: "FilePath" now says where the file is, and the origin gets its own name.
- The blob path comes from the store's own name for the file, not from an unrelated source name. This removes the extension mismatch by construction; the `Format` fallback fixes it for legacy facts.
- The original path is kept for provenance: upload and USB debugging, and the rekordbox rebuild's missing-files list.

## Alternatives considered

- **Keep FilePath as the origin and add a `BlobPath` fact.** Rejected: the name "FilePath" would keep misleading, and old facts would need the same fallback anyway.
- **Find the blob by listing `blobs/<hh>/<hex>.*`.** Rejected: the projection is a pure fold that also runs on replicas, which have no files.
- **Derive only from `Format`, no stored path.** Rejected as the sole rule: readers want a fact that names the exact file. `Format` is the fallback for legacy values.
- **A mandatory migration that rewrites every FilePath.** Rejected: replicas and old logs still need the fallback. The backfill (5) stays explicit.
- **`OriginalPath` as a file-derived scalar, not united.** Rejected: when a purchase wins a merge (ADR-013 amendment 2026-12-07), the upload's name would vanish from the live track.
- **`SourceName` (file name only).** Rejected: the folder (album folder, USB device directory) is useful, and the name is the path's last component.

## Consequences

- New FilePath values are relative store paths, while old ones are absolute inbox or staging paths; both resolve.
- Tracks hit by the extension mismatch become playable after the release, with no fact written.
- `carry_rule` gains `OriginalPath => Union`. The exhaustive `MusicValue` matches (display name, sources, projection) gain an arm.
- The lockstep release in 6 is required.
