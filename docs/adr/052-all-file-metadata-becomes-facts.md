# ADR-052: All file metadata becomes facts

## Status

Proposed, 2026-12-07. Joakim decided: "All metadata should become facts." The `Service` variant (2) is pending his answer.

- **Builds on:** ADR-004 (lockstep), ADR-013, ADR-018, ADR-035 (schemaless service facts), ADR-037 §4, ADR-050 (same lockstep release).
- **Amended by ADR-063 (2026-12-11):** §5 the backfill writes File claims.

## Context

- Two tag tables drift apart: `library_ingestion::fact_generator::find_field` (reading facts) and `lossless_encoder::tags::vorbis_view` (writing the FLAC). The TXXX BPM refusal (fixed in 7b79b4c4) was such a drift. Fields like `recording_date`, `track_url`, `label_url` and `fileowner` are read only as Vorbis comments, case-sensitively, so the same fields in an AIFF's ID3 TXXX frames never become facts.
- `discover_all_fields` keeps only the last value of a repeated key, and binary values become the text "(binary data)".
- There are no Serato or Traktor parsers. Cues and grids already have homes: `MemoryCue` (multi-valued) and `BeatGrid` (one anchor). Rekordbox embeds nothing in files; its cues and grids arrive through the XML import.

## Decision

1. **One mapping table** (`tag_vocabulary`, a small component used by `library_ingestion` and `lossless_encoder`).
   - **Read side:** `KnownField → [container keys]`: ID3v2 frame ids, TXXX descriptions (case-insensitive), Vorbis names (case-insensitive), MP4 atoms, RIFF INFO and AIFF NAME/AUTH.
   - **Write side:** each field has one canonical Vorbis key, used by `vorbis_view`.
   - Fields map only onto existing `MusicValue` variants (Isrc, Label from TPUB/LABEL/ORGANIZATION/PUBLISHER, RecordingDate/Year, BeatportTrackUrl, BeatportLabelUrl, BeatportTrackId from `fileowner`, Key, Bpm, Comment, BandcampUrl, EncoderSoftware, EncodedBy, and the standard name fields).
   - Container precedence within one file: the primary tag, then ID3v2 > Vorbis > MP4 > APE > RIFF INFO/AIFF text > ID3v1, filling only what is missing.
   - **Round-trip law (tested):** `tag_facts(vorbis_view(source)) == tag_facts(source)` for every field. **Completeness law:** every item in the file becomes a mapped fact or a `FileTag` (2).
2. **Unknown fields: `MusicValue::FileTag { from: ContentHash, container: TagContainer, key: String, value: TagData }`.**
   - `TagContainer`: `Id3v2{frame}`, `Vorbis`, `Mp4`, `RiffInfo`, `AiffChunk`. `TagData`: `Text(String)` or `Binary{sha256, len, inline: Option<base64>}` (inline up to 16 KiB).
   - `from` names the file that stated it (the blob, or a converted FLAC's `EncodedFrom` source). Multi-valued, carried with `CarryRule::Union`, so it stays attributable after a merge.
   - Content source, like tag facts. Not in `TrackInfo` or search; listed by `mdma library fact`.
   - A new variant, so it ships in **Release B's lockstep, together with ADR-050's `OriginalPath`**.
   - **Proposed, pending Joakim:** add `MusicValue::Service(ServiceValue)` (ADR-035 §5.6) in the same release, so services can attach their own per-track facts (a purchase date, a rekordbox colour, "last played on CDJ") without another lockstep. The library stores, carries and shows them but doesn't interpret them.
3. **DJ-software data.**
   - **Parsed into existing facts** (no new variant, can ship before B): Serato `Markers2` (ID3 GEOB, Vorbis `SERATO_MARKERS_V2`, MP4 freeform): CUE → `MemoryCue{Hot, index, label}`, LOOP → `MemoryCue{Loop{length_ms}}`; legacy `Serato Markers_` the same; `Serato BeatGrid` → `BeatGrid` only for a single terminal marker (constant tempo), variable grids raw. No MP3 cues until the encoder-delay offset rule is verified.
   - **Raw only** (`FileTag`): Traktor PRIV `TRAKTOR4`, Serato `Overview` (digest only), `Autotags`, `Analysis`, AIFF MARK/INST/APPL/COMT/ANNO (often DAW markers).
4. **Converted FLACs are read from their foreign block.** For a blob with `EncodedFrom`, the authoritative tag is the ID3 chunk in the `aiff`/`riff` APPLICATION block, read without decoding (a header-only AIFF in memory parsed by lofty). The Vorbis view is never the source of truth.
5. **Backfill: `identity backfill --tags`** (`include_tags`, serde default) on the identity worker's lane re-reads every live blob through (1), (3) and (4) and **only fills attributes with no live value from any source**; it adds `FileTag` and cue members not already present. `dedup --deep` runs it too.
6. **Extract before a merge archives.** `merge_into` reads the loser's blob tags and unites its `FileTag` and parsed cue facts into the winner before archiving, so an archived converted copy's `aiff` block is never the only home of DJ-software data.

## ADR-037 coupling

Check 5.4 compares the source's tag facts with the FLAC's. Any mapped field without a matching Vorbis write turns conversions into refusals; the round-trip law in (1) is the guard, so the table lands before reconvert (ADR-051) and before the backfill writes anything. Only mapped facts are compared; `FileTag` facts are not, because the lossless record is the foreign block that check 5.3 proves.

## Consequences

- AIFF, WAV, FLAC and MP4 files with the same tags give the same facts.
- `FileTag` (and `Service`, if accepted) need the Release B lockstep.
- Serato cues and constant grids appear on tracks without a rekordbox round trip.
