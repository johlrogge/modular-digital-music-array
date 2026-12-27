---
status: dropped
why: the rekordbox XML path gets maintenance only (ROADMAP).
---

# rekordbox export: CaseFoldedUri newtype with ASCII case folding

Moved from GitHub #30.
Labels: enhancement

Hotfix 0.20.1 fixed `mdma rekordbox export` by calling `.to_lowercase()` at six lookup sites (four in `components/rekordbox_xml/src/lib.rs`, two in `projects/mdma-cli/src/main.rs`). Two problems remain: a seventh map keyed on a location URI gets no prompt to fold, and `to_lowercase()` is full Unicode folding (Turkish i, ß to "ss"), where URI comparison wants `to_ascii_lowercase()`.

Done when:

- a `CaseFoldedUri` newtype in `rekordbox_xml` folds with `to_ascii_lowercase` on construction, and every map or set keyed on a location URI uses it;
- a short ADR says that `RekordboxTrack.location` keeps its original case in the XML, lookups go through `CaseFoldedUri`, and no other normalisation is in scope;
- tests cover short hash plus case mismatch together, a case-mismatched update in `playlist_updates`, and that the refreshed entry wins on a case mismatch.

Only the rekordbox export path; other string comparisons stay as they are. Related: #23 (rekordbox export end-to-end test).

Closed without doing: the rekordbox XML path gets maintenance only (ROADMAP).
