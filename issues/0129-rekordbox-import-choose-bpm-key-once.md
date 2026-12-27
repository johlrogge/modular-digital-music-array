---
status: dropped
why: the XML enrich path gets maintenance only (ROADMAP).
---

# rekordbox import: choose BPM and key once per library track

Moved from GitHub #129.
Labels: enhancement

When several rekordbox tracks match one MDMA track (in Joakim's 2026-11-20 XML, 33 tracks exist twice: an MDMA export under `mdma_rekordbox/` plus the original), enrichment runs per copy. BPM and key are last-copy-wins, so differing copies churn facts and can pair one copy's BPM with another's grid. Cues are the union of all copies, so cues deleted in MDMA come back from stale exports, against ADR-005 (MDMA owns cues). The grid already gets one decision per track (`choose_grid`).

Done when:

- a generic `choose<T: PartialEq>(copies, extract) -> Choice<T>` (Keep / Write / Conflict) decides grid, BPM and key;
- enrichment is driven from the `matched_by_hash` groups, removing the `grid_written` set and the `grid_choices[hash]` indexing;
- BPM and key conflicts are reported like `grid-conflict`;
- cues are decided per group too, preferring the copy that isn't an MDMA export, or reporting the differences.

Closed without doing: the XML enrich path gets maintenance only (ROADMAP).
