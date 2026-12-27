---
status: dropped
why: the private short_hash is gone; the one format! left is the polybar contract.
---

# CLI: remove the duplicate short_hash and the hand-rolled format in handle_playback_now

Moved from GitHub #14.

Two places in `projects/mdma-cli/src/main.rs` bypass `track_formatter`: a private `short_hash` (around line 835) duplicating `track_formatter::short_hash`, and `handle_playback_now` (around line 2501) printing `"{}  {} - {}  [{}]"` itself. That output is the polybar contract (`scripts/polybar/mdma-now-playing.sh`), so it drifts silently if the canonical format changes.

Done when both use `track_formatter` (`short_hash`, `format_track_line`) and the local copies are gone.

Closed without doing: the private short_hash is gone; the one format! left is the polybar contract.
