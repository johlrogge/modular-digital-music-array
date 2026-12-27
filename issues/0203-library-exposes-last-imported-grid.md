---
status: done
---

# Library: expose the last rekordbox-imported beat grid and fact sources per track

Moved from GitHub #203.
Labels: enhancement

The rekordbox import decides grids three-way with the last imported grid as base (ADR-005, amended 2026-12-08): MDMA unchanged and rekordbox changed takes rekordbox's; MDMA changed and rekordbox unchanged keeps MDMA's; both changed is a conflict that rekordbox wins. The base isn't visible: `TrackInfo.beat_grid` has no provenance and `GetFacts` returns no source or time, so `last_import_grid` in `projects/mdma-cli/src/rekordbox.rs` returns `None` and rekordbox always wins.

ADR-057 needs the same: import change lines should show where the old value came from (rekordbox USB, rekordbox XML, user, analysis), but `BeatGridInfo`, `CueInfo` and `TrackInfo` (library_ipc_protocol, around 1622-1775) carry no `FactSource`. Priority (2026-12-10): the 11 August rekordbox truncations were asserted as User, so dry runs report them as "unknown source"; Joakim chose to wait for this rather than a one-off retract command, so it should come soon.

Done when the library exposes the source of the latest live grid and cue facts (or a per-source latest-grid query), MDMA edits carry a distinguishable source (e.g. the console editor's tool name), the import's seam is filled, and the keep-MDMA and both-edited cases are tested end to end.

Done: a73a8171 (GridMethod on grids) plus the "kept MDMA edit" tally in rekordbox_import/apply.rs.
