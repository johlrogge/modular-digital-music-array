# ADR-057: Rekordbox stick import

## Status

Accepted, 2026-12-10 (Joakim).

- **Amends:**
  - ADR-045 item 2: `pioneer_export` is no longer the only user of cdj-media (see its amendment of 2026-12-10).
  - ADR-034 §4: a new energy source and the stick energy rule (see its amendment of 2026-12-10).
- **Builds on:**
  - ADR-005: the rekordbox round-trip contract (MDMA is the primary; no Pioneer facts in the library).
  - ADR-018: a source's identity is its tool plus origin kind.
  - ADR-034: rating ↔ energy, `Stars::from_rating`, the three-way merge.
  - ADR-045: cdj-media and the stick layout (`PIONEER/rekordbox/export.pdb`, ANLZ, `Contents/`).
  - ADR-046 and ADR-048: `KnownFiles`, `library_scan`, the upload plan, the OS hash cache.
  - ADR-047: the track matcher evidence ladder.
  - ADR-052: file tags win for title and artist.
  - ADR-056: tests prefer memory over disk.
- **Issues:** #200 (import rekordbox analysis from a Pioneer USB stick), #205 (finer BPM precision; grids from ANLZ).

## Context

- **Today the import is CLI-only and XML-only:** `mdma rekordbox import <xml>` (`projects/mdma-cli/src/rekordbox.rs`). Many DJs keep no exported XML, but they do have a stick that rekordbox wrote.
- **The import was just split in two:**
  - an input stage: parse, then `match_tracks`;
  - a source-agnostic `apply_import(playlists, results, options, library, enrich: Option<EnergySync>, out, err)`. The energy exchange state is injected.
- **cdj-media 0.2.0 (pinned, ADR-045 §7) reads as well as writes.**
  - `Pdb::from_bytes` and `Database::from_pdb` give tracks, playlists and folders.
  - `AnlzFile::from_bytes` gives the beat grid (PQTZ) and the hot and memory cues (PCOB).
  - PCO2 (cue names and colours) is raw bytes only.
- **What each format holds, and what the library can hold:**

  | | Stick (ANLZ) | XML | Current model types (`rekordbox_xml`) | Library fact |
  |---|---|---|---|---|
  | Beat grid | **every beat:** beat in bar, tempo as u16 hundredths of a BPM, time in whole ms | one `<TEMPO>` per anchor: `Inizio` (s), `Bpm`, `Metro`, `Battito`, with the decimals rekordbox writes | `TempoAnchor { inizio_seconds: f64, bpm: Option<f32>, … }` | `BeatGrid { first_beat_ms: u32, bpm: Bpm (u32 hundredths), beats_per_bar }`, **one constant-tempo anchor only** |
  | Cues | `time` and `loop_time`: u32 ms | `Start` and `End`: seconds with the decimals rekordbox writes | `PositionMark { start_seconds: f64, end_seconds: Option<f64>, … }` | `MemoryCue { position_ms: u32, kind (Loop { length_ms: u32 }), … }` |
  | Track BPM | track row: hundredths of a BPM | `AverageBpm` | `average_bpm: Option<f32>` | `Bpm` (u32 hundredths) |

- **The stick is the finer source.** It holds every beat at its exact ms with its own tempo. The XML only gives the anchors, at the decimals rekordbox prints. The exact XML decimals are measured on the `CDJ_RB_HW1` XML and stick pair, which is the same collection.
- **The facts carry no import provenance beyond their source.** Today every rekordbox import writes with `rekordbox_source(version)` = `FactSource::new("mdma", version, "Rekordbox")` (`library_ipc_protocol`), and `library_projection` folds Latest.

## Decision

1. **Release 1 is the laptop CLI.**
   - `mdma rekordbox import <stick-root> [--enrich] [--dry-run] [--no-audio]`.
   - **A directory that contains `PIONEER/rekordbox/export.pdb` is a stick.**
   - **A directory without it is refused** with a clear error: `not a rekordbox stick: <dir>/PIONEER/rekordbox/export.pdb not found (an XML import takes the .xml file)`.
   - XML input stays a file, as today.
   - **Release 2 is the Pi Drives-page path.** It needs the apply policy (`apply_import` and what it calls) moved out of mdma-cli into a component. That is an extraction, never a copy.
2. **A new component, `pioneer_import`, is a pure reader that loses nothing.**
   - Input: the bytes of `export.pdb`, plus a lookup from an ANLZ path (as the pdb names it) to that file's bytes. Output: `RekordboxTrack` and `RekordboxPlaylist`, the source-neutral rekordbox model, documented as such on the types in `rekordbox_xml`. The XML parser and the stick reader both produce them.
   - **The component never touches the filesystem.**
   - **No lossy step through the XML model.** The model types are reused only because none of them rounds below what the stick holds:
     - a beat time in ms goes into `inizio_seconds: f64` without loss;
     - hundredths of a BPM go into `bpm: f32` without loss (f32 holds every hundredth from 20.00 to 999.99, and `Bpm::from_f32` gives the same hundredths back);
     - a cue time in ms goes into `start_seconds`/`end_seconds: f64` without loss.
   - **Grid:** PQTZ becomes a `TempoSet`.
     - There is an anchor at the first beat, one at each change of tempo or meter, and one at any beat that the anchors before it would rebuild more than 1 ms off.
     - **So every PQTZ beat is rebuilt from the TempoSet within 1 ms, the stick's own resolution. This is checked by a test (decision 12).**
     - Each anchor's Battito comes from PQTZ's beat-in-bar. The existing `classify` and `grid_from_tempo` are reused.
   - **Cues:** PCOB becomes `PositionMark`: hot slots 0..7, memory −1, loops type 4 with an end, empty name.
   - **Rating:** pdb stars 0–5 become `rating = stars × 51`, so `Stars::from_rating` (ADR-034 §1.2) stays the one conversion.
   - **Playlists** are flattened as the XML parser does it.
   - **A missing or undecodable ANLZ file** keeps the track without a grid or cues and gives a warning.
   - **Guard:** if a later rekordbox_xml change made any of these fields coarser than the stick, the stick path must get its own grid type before that change lands. The rebuild test in decision 12 catches it.
3. **Provenance: stick facts have their own source.**
   - `library_ipc_protocol` gains `REKORDBOX_USB_ORIGIN = "RekordboxUsb"` and `rekordbox_usb_source(version)` = `FactSource::new(USER_TOOL, version, REKORDBOX_USB_ORIGIN)`, next to `rekordbox_source`. Because identity is tool plus origin kind (ADR-018), the library can tell XML facts from stick facts. The version is never identity.
   - The input stage chooses the source (XML: `rekordbox_source`; stick: `rekordbox_usb_source`), and `apply_import` gets it injected, the same way it gets the energy state. `apply_import` keeps no source of its own.
   - `energy_sources()` gains the new source, so a clear retracts stick energy too (ADR-034 §4.3).
   - The CLI's list of origin names (`mdma-cli/src/fact.rs`) gains "imported from a rekordbox USB stick".
4. **Identity: hash first, then metadata.**
   - Stick files are hashed through `library_scan` with the OS hash cache (ADR-048 §8), never on the stick.
   - They are resolved through `KnownFiles` first:
     - **Live:** definitive, **"same file (<tier>)"**. This is a new `MatchConfidence` variant; it skips the metadata ladder.
     - **Deleted or Purged:** skipped and reported.
     - **New:** the `track_matcher` ladder (ADR-047), with the same rules as the XML.
5. **Same track, different file.** A file that is New by hash but has a definitive metadata match (for example a hi-res FLAC in the library and an AIFF on the stick) takes the uniform path:
   - it gets playlists, grid, cues, BPM, key and energy;
   - it is reported as **"matched by metadata (different file)"**;
   - its audio is not uploaded.
6. **Energy from stick ratings.** There is no stored base for a stick; under ADR-034 the base counts as 0★.
   - An empty local energy is filled.
   - Agreement writes nothing.
   - Disagreement is a conflict: local wins, and it is reported on every run.
   - Energy is written with `rekordbox_usb_source`.
   - `rekordbox-exchange.json` is neither read nor written for a stick import.
7. **Stale stick grids: the stick wins over MDMA's own analysis.** Rekordbox is the master for grids.
   - Every change is listed as old → new, with the source of the old value.
   - A dry run comes first.
   - The plan shows the stick's export date.
   - There is no staleness logic.
8. **Precedence between XML and stick facts.**
   - **One rule: compare at the precision of the incoming source.**
     - Each input declares its precision: the stick in whole ms and hundredths of a BPM; the XML at the decimals rekordbox writes for `Inizio`, `Bpm` and `Start`, measured on the `CDJ_RB_HW1` pair.
     - The incoming value is compared with the current fact rounded to that precision. Equal means current, and nothing is written. This is not a special case for stick facts; it is how every comparison in `apply_import` is done.
   - **So an XML import never downgrades a stick fact it agrees with.** A stick grid or cue that matches the XML within the XML's precision counts as current (0 writes), and the finer stick value stays.
   - **Real differences (beyond the incoming precision): the import being run wins** (rekordbox is the master, and the run is the newest rekordbox data the user handed over). The change is listed old → new with the old value's source (`RekordboxUsb`, `Rekordbox`, user, analysis), and the dry run shows it first.
   - Cues follow the same rule, together with decision 9's label rule.

   ### Future: selectable grids

   - A beat grid always comes whole from one source. Grids from different sources are never mixed (for example a future Pi analysis grid and a rekordbox grid cannot be combined, not even anchor by anchor).
   - Because facts keep their source (decision 3), the library can hold one grid per source: rekordbox XML, rekordbox stick, future Pi analysis, user edits.
   - Later, the user selects which stored grid is active per track (or a node default). Until that exists, the latest written grid is active, as today (`library_projection` folds Latest).
   - Release 1 does nothing to prevent this: it writes whole grids with their own source and never merges with another source's grid.
9. **Cue names and colours are out of release 1.** An issue is filed on cdj-media for typed PCO2 reading (johlrogge/cdj-media#7).
   - An unlabelled cue matches an existing cue at the same position (compared as in decision 8), whatever that cue's label, so a stick re-import never strips labels that came from the XML.
   - Two different non-empty labels at the same position still differ.
10. **Audio comes along by default.**
    - Files that are New by hash and match nothing by metadata are uploaded and ingested through the existing path (PcmHash dedup, auto-merge) before resolution.
    - AIFF conversions are awaited through `KnownFiles`.
    - Ctrl-C is safe, and running again resumes: resume is re-plan.
    - `--no-audio` skips the upload; those tracks are reported as unmatched.
    - A dry run shows the upload plan (count and bytes).
11. **Safety.**
    - The stick is only ever opened read-only; nothing is written to it.
    - Real (not dry) hardware runs happen only on `mdma-stage2.local`.
    - `CDJ_RB_HW1` is mounted read-only (`-o ro`) for every run and never written.
    - `MDMA_TEST` is used for the export → import roundtrip: importing an MDMA-written stick writes 0 facts.
12. **Tests (ADR-056).** The reader and the planning are pure. Sticks are built in memory with cdj-media's `ExportBuilder::build()`, never `write_to`. The ANLZ lookup is a map from path to bytes.

The pipeline (release 1):

1. **Detect:** `<root>/PIONEER/rekordbox/export.pdb` exists, so this is a stick; otherwise the run is refused (decision 1).
2. **Read:** `pioneer_import` gives tracks, playlists and warnings.
3. **Hash:** `library_scan` with the OS hash cache.
4. **Resolve:** `KnownFiles`, then the ADR-047 ladder for New.
5. **Plan:** matches by tier, skips, the upload plan, grid and cue changes old → new with the old value's source, energy decisions, and the export date. `--dry-run` stops here.
6. **Upload:** unless `--no-audio`; the run waits for `KnownFiles`.
7. **Apply:** `apply_import(…, source: rekordbox_usb_source, precision: stick, enrich: Some(EnergySync with base 0★, not persisted))`.
8. **Report:** as the XML import, plus the new tiers and skip reasons.

## What the library keeps and loses, and what #205 needs

- **Kept today:**
  - constant-tempo 4/4 grids: the first beat in ms and the tempo in hundredths of a BPM. That is exactly the stick's resolution, because `BeatGrid { first_beat_ms: u32, bpm: Bpm }` matches PQTZ's ms and hundredths;
  - cues in ms;
  - track BPM in hundredths.
- **Lost today, in the fact rather than the reader:**
  - **variable-tempo grids:** `MusicValue::BeatGrid` is one constant anchor, documented as such. A variable grid is reported, not written, as for the XML (`TempoKind::Variable`);
  - **non-4/4 and meter changes after the first anchor;**
  - **per-beat positions** beyond what one anchor and a tempo rebuild.
- **#205 follow-up (its own ADR):** a grid fact that holds a tempo map, a list of `(time_ms, bpm hundredths, beat_in_bar)` anchors, written only where a constant grid cannot rebuild every beat within 1 ms. The reader already produces that TempoSet, so #205 changes the fact, `library_projection` and the writer in `apply_import`, not the reader. Until then, release 1 writes what the current `BeatGrid` holds and reports the rest.

## Out of scope

- **The Pi path** (release 2).
- **Cue names and colours.**
- **Title and artist edits made in rekordbox:** file tags win (ADR-052).
- **Comments, colour labels and play counts.**
- **CDJ history:** ADR-045 Phase C, which will later reuse this reader.
- **Waveforms and artwork.**
- **The tempo-map fact** (#205 follow-up above).
- **Selecting among stored grids** (future).

## Alternatives considered

- **A separate `mdma cdj import` command.** Rejected: it is the same rekordbox import from a different input.
- **Reading a directory without `export.pdb` as XML.** Rejected: a directory that is not a stick is more likely a mistake than an XML import, and XML input is a file.
- **A stick-specific apply.** Rejected: `apply_import` is already source-agnostic. The source and the precision are injected.
- **A new stick model type.** **Not needed now, kept as the fallback.** Today's `TempoAnchor` (f64 seconds, f32 BPM) and `PositionMark` (f64 seconds) hold the stick's ms and hundredths without loss, and the rebuild test proves it for every beat. If the model ever becomes coarser than the stick, or a field the stick has and the model lacks becomes needed, the stick path gets its own type (decision 2's guard).
- **One source for both imports.** Rejected: XML and stick facts could not be told apart, and the precision rule could not say which value is finer.
- **The stick always beats the XML.** Rejected: decision 8's rule (the import being run wins real differences) is accepted instead.
- **Reading the stick inside the component.** Rejected: bytes in, model out keeps it pure (ADR-056).
- **Using the exchange base for sticks.** Rejected: a stick is not an exchange MDMA took part in.
- **Staleness logic for grids.** Rejected: rekordbox is the master; the listing and the dry run are enough.
- **Writing a hash cache or marker on the stick.** Rejected: the stick is read-only, always.

## Consequences

- A DJ with only a stick can import playlists, grids, cues, BPM, key and energy, and bring the audio in.
- The library can tell stick facts (`RekordboxUsb`) from XML facts (`Rekordbox`). A later XML import never coarsens a stick fact it agrees with.
- `energy_sources()` grows to three sources, and the console clear retracts stick energy too.
- `MatchConfidence` gains "same file (<tier>)", and the report gains "matched by metadata (different file)".
- Energy conflicts from a stick repeat on every run, by design.
- cdj-media has two users, so a pin bump affects both.
- Variable-tempo grids from a stick are read in full but not stored until the #205 tempo-map fact exists.
- Release 2 has to extract the apply policy first.

## Test plan

- `pioneer_import` with in-memory sticks:
  - ratings 0–5;
  - constant, variable and not-4/4 PQTZ;
  - **every PQTZ beat is rebuilt from the TempoSet within 1 ms** (property test over generated grids);
  - **hundredths of a BPM → f32 → `Bpm::from_f32` is the identity** over 2000..=99999;
  - hot, memory and loop cues in ms;
  - playlists in order;
  - a missing or garbage ANLZ keeps the track and gives a warning.
- Directory rule: a directory without `export.pdb` is refused with the message.
- Provenance: stick facts carry `rekordbox_usb_source`, XML facts `rekordbox_source`; `energy_sources()` includes both.
- Precedence:
  - an XML grid or cue equal to a stick fact at XML precision writes nothing;
  - one beyond that precision is written and listed old → new with the old source;
  - a stick import over an XML fact compares at stick precision.
- Resolution: Live / Deleted / Purged / New, and same track, different file.
- Energy table: fill, agree, conflict; no exchange file touched.
- Cue labels: an unlabelled cue at a labelled cue's position writes nothing; different labels differ.
- A dry run writes no facts and uploads nothing.
- Roundtrip: a `pioneer_export` build imported writes 0 facts (in memory; then on `MDMA_TEST` on stage2).
