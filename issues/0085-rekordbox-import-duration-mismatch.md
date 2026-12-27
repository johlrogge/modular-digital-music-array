---
status: dropped
why: the XML enrich path gets maintenance only (ROADMAP).
---

# rekordbox import accepts artist+title matches with mismatched duration

Moved from GitHub #85.
Labels: bug

The rekordbox import (`projects/mdma-cli/src/main.rs`, the enrich/match path) treats `Definitive(_, ArtistTitleOnly)` as matched even when durations differ, while the Bandcamp playlist import (`components/playlist_import`, `match_source_playlist`) reports such cases as `DurationMismatch` and writes nothing. So a radio edit can be matched to an extended mix, and cues, BPM and grid land on the wrong track.

Done when the rekordbox import uses `playlist_import`'s matching policy through a small adapter (or the difference is documented) and its summary reports duration mismatches as playlist import does.

Closed without doing: the XML enrich path gets maintenance only (ROADMAP).
