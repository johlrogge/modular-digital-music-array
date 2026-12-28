# #250 slice 3: rekordbox's phrase analysis on the timeline (Ludwig 1702)

Designed by the architect on 2026-12-28. **Not built: Joakim dropped it (Ludwig 1713).** "I don't care about rekordbox phrase analysis. I want our beats to line up with rekordbox's. Maybe it is just that we need to pad where we start 32 beat counts from. We have planned to mark the first beat in the first phrase before, and we have planned to push the tail when the next phrase starts a few beats off (typically after a drop or intro)." For the user's own sections he chose MDMA's blocks, section starts plus every 16 bars inside a section, and jumps that follow those lines. That is designed separately; the rekordbox design below is kept for the record.

## What rekordbox stores
- A `PSSI` tag in each track's `.EXT` file on the stick. The XML carries nothing, so this is stick-only.
- It holds a mood (high, mid, low), a lighting bank, an end beat, and one entry per phrase: its beat, its kind and a variant (Intro, Up 2, Down, Chorus 1, Verse 3, Bridge, Outro), plus a fill beat.
- cdj-media 0.5.0, already pinned, reads it (`TrackAnalysis.phrases`). MDMA drops it today (`pioneer_import/src/reader.rs:167-203`), and every phrase line is a 16-bar lattice from beat 1.
- **Coverage (devops, read-only, 2026-12-28):** JOHLYROGER has 157 of 873 `.EXT` files with PSSI (18%). Neither of Gloria's two analysis files has it (P055/0003066B and P004/00008068; their `.2EX` files weren't checked). So this slice shows Gloria nothing until rekordbox analyses her phrases.

## Design
- **Positions:** a phrase's PQTZ beat becomes a lattice index of the imported grid, an exact index shift. Sections follow the shown grid by index, as `CueOnBeat` does, so they move with every nudge, `b` and `p`.
- **Fact:** one `StructureByRekordbox` per track, in rekordbox's own terms (mood, bank, kind, variant, fill beat), with beats strictly increasing. A later user structure is a separate type, tiered above it.
- **Projection:** `shown_structure()` in `library_projection`: the latest rekordbox value, with a user one winning when it exists.
- **Lines:** with a structure, a line at each section start and every 16 bars within a section; before the first section, the old lattice. `phrases_ms` keeps its meaning, so the overview, the zoomed view, `h`/`l` and the deck's PgUp/PgDn follow with no JS.
- **Timeline:** `structure: null | {by: "rekordbox", sections: [{at_ms, kind, variant, label}]}`; the label text is made in Rust.
- **Re-import:**
  - the same PSSI writes nothing;
  - a changed one is replaced;
  - no PSSI states nothing and retracts nothing;
  - it is written only when the live rekordbox grid has the incoming lattice (Write, Unchanged, BarOne), else reported as "phrases skipped: no rekordbox grid";
  - a user structure is never touched.
- **Counting:** a `Structure` section in the import report and in dry-runs, always imported, like the grid.

## Slices
| Slice | What | Size |
|---|---|---|
| R1 (Rust) | fact, fold, wire, lines, timeline; then reader and import. Lines visible on stage2 for Gloria | ~470 lines + 700 of tests, 2-3 d |
| J1 (JS) | labels on the zoomed view and the overview strips, parallel with R1 | ~70 lines + 90 of tests, ½-1 d |

R1 runs after the phrase anchor fix (Rust, one at a time). A `PhraseOffBar` warning counts phrase starts off bar 1, which proves the numbering on the whole stick.

**Left out:** entering a user structure, mapping to MDMA's blocks, colours by kind, section-jump keys, fills, variable tempo, writing PSSI to sticks, and cues from structure (slice 4).

## Verify on stage2
1. Dry-run import of JOHLYROGER: the structure count and the off-bar count (near 0).
2. The real import.
3. Gloria's `/timeline`: `structure.by` is "rekordbox", and her cues at beats 272, 336, 368, 432, 592 and 624 sit on `phrases_ms`.
4. A second import writes 0 structure facts.

## ADR amendment (ADR-067 §5, ADR-059 §3)
The structure is stored in rekordbox's vocabulary, not mapped at import. The mapping to MDMA's blocks applies when the user accepts the draft, in one function in `music_facts`. A merge doesn't carry it; a re-import restores it.

## Decisions for Joakim
1. Labels: rekordbox's names (recommended), or MDMA's blocks (Buildup, Drop…).
2. Lines: section starts plus 16 bars within (recommended), section starts only, or both kinds side by side.
3. Jumps follow those lines (recommended), or stay 16 bars.
4. A copy with no PSSI on re-import states nothing (recommended), or retracts.
5. The ADR amendment: store rekordbox's vocabulary and map later (recommended), or map at import.
