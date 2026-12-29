# #250: an imported grid's phrase anchor is one bar late (Gloria, Ludwig 1696)

Investigated by the architect on 2026-12-28. Joakim chose (Ludwig 1702): rule A; rewrite at the next stick import after a dry-run count; leave user grids; the structure import goes into v0.69.0; the fix goes into v0.69.0. It is built after C4 S1, since Rust builds go one at a time.

## Cause
- **The readers:** both the stick reader and the XML reader put beat 1, the anchor for bars and phrases, on the first downbeat they store (`components/rekordbox_xml/src/lib.rs:331-334`, `:477-479`, `:599-602`).
- **What rekordbox says:** rekordbox's bar 1 is the bar its first beat sits in, given by `Battito`. Gloria's first beat is at 461 ms with Battito 2, so bar 1 starts at about 0 ms, while MDMA's beat 1 is at 1846 ms.
- **The effect:** every phrase line is one bar late. Bars agree, which is why the bar-phase report found nothing.
- **Which tracks:** every rekordbox grid whose first listed beat is not beat 1 of its bar, probably most of the library. A dry-run import counts them.
- **Why a re-import doesn't fix it:** the import treats a beat 1 moved by whole bars as unchanged (`components/rekordbox_import/src/grid.rs:78-118`, `:194`), so even a fixed reader wouldn't rewrite stored grids.
- **What is downstream:** the timeline, the JS and `BeatGrid::phrases` follow `beat_one` correctly.

## Gloria's cues, counted from 0 ms
They fall on beats 0, 64, 128, 272, 336, 368, 432, 592 and 624. With 16-bar phrases (64 beats) from 0 ms, the first three are on phrase lines. The other six are 4 bars into or before a phrase: no single lattice fits them all. Those six need real structure, rekordbox's phrase analysis (ADR-067 §5, slice 3).

## Fix (Rust only, small)
1. **Reader:** one rule, `bar_one = first_listed_index - (bar_position - 1)`. An import's beat 1 is the bar start at or before rekordbox's first listed beat, which may lie before 0 ms. Beat 0 is unchanged, so no `CueOnBeat` moves.
2. **Import:** a new case, `BarOne`. When rekordbox's grid is the one shown and the incoming grid differs only in beat 1 by whole bars, it is written as a re-read of rekordbox. A user grid shown on top is never replaced. It is idempotent and reported in the dry-run.
3. **ADR-059:** amended in §1 and §7. §7's premise, "rekordbox carries no phrase phase", is reversed by a new fact: `Battito`.

Tests first, in `rekordbox_xml`, `pioneer_import`, `rekordbox_import` and `api/timeline.rs`. About 45 lines of code and 150 of tests.

## Verify on stage2
1. Dry-run import of JOHLYROGER: the `BarOne` count.
2. The real import.
3. Gloria's `/timeline`: `beat_one_ms` 0, `phrases_ms[0]` 0, and the first three cues on phrase lines.

## Joakim's decisions
1. **The anchor rule:**
   - A, the bar of rekordbox's first beat (recommended);
   - B, the first bar at or after 0 ms;
   - C, from the cues;
   - D, no change: use `p` by hand.
2. **Existing tracks:** rewrite them at the next stick import, after the dry-run count (recommended), or apply the rule to new imports only.
3. **User grids that inherited the late anchor:** leave them; `p` fixes them (recommended).
4. **Rekordbox phrase import (structure, slice 3):** does it move up?
