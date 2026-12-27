---
status: open
roadmap: bandcamp
---

# Bandcamp sync writes artist+title candidates whose duration differs

Moved from GitHub #197.

`track_matcher::match_track` returns `Ambiguous(DurationOff)` when several artist+title candidates exist and none is within ±2 s (`components/track_matcher/src/lib.rs`). `components/playlist_import/src/matching.rs` (around line 68) turns every `Ambiguous` into "write all candidates" for Bandcamp playlist sync, so two versions of a song with the wrong lengths both go into the playlist and the match cache, against ADR-032 ("a track whose duration differs is not written"). Found reviewing the ADR-047 fix; predates it.

Done when `Ambiguous(DurationOff)` is not written and is reported as unmatched with the reason, "write all" stays only for ambiguity among candidates that fit the duration, and a test covers it.
