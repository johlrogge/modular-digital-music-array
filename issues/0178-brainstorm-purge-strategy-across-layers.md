---
status: open
roadmap: library
---

# Brainstorm: purge strategy across layers (recordings, deleted, explore)

Moved from GitHub #178.
Labels: enhancement

Joakim's note (2026-12-04) for a later brainstorm. Today recordings have a bin with explicit purge, never automatic (ADR-039 bin amendment, ADR-033); tracks have soft delete (`Deleted` fact, bytes kept); playlists have a file-based bin; the explore layer (e.g. YouTube Music downloads) is planned as refetchable material.

Questions: one purge model for every layer (`library.lifecycle` is already a library key; #173 plans a library cover store); policy per layer (user material never auto-purged, explore material with retention rules); a "free up N GB" action that suggests candidates rather than deleting silently; reference counting for blobs shared across layers; what the bin and explore views show, and undo.

Joakim, 2026-12-18: some users, the beta tester among them, want a deleted track gone gone, data included. That reverses the assumption that a deleted track's facts stay forever:

- purging removes the track's facts (title, artist, grid, cues, plays, edits) as well as its bytes;
- fact-log compaction does the removing; it is needed anyway as every edit becomes a fact (each grid nudge, each `b`/`p`), and fits the ADR-063 R2 log rewrite and stainless 0.7's checkpointed folds;
- open: whether a purged track is still recognised, e.g. a bare hash marker (PcmHash/ContentHash) the user may also remove, so imports and syncs don't bring it back;
- compaction limits grid-editor undo, e.g. keep the last N days or N edits per track.

Done when a brainstorm session has produced a purge model to plan from.
