---
status: dropped
why: polish or refactor, untouched since November.
---

# Queue a narrowed playlist subset through the playlist route

Moved from GitHub #105.

When a playlist page is narrowed by search or filters, the console queues the visible rows through the hash route, relying on narrowed rows always having a resolved hash; that's the last UI-state `if` in `static/js/playlist.js`.

Done when `POST /api/playlists/:name/queue {action, positions, version}` exists, the server applies `entries_for_playback` to the chosen positions (so the skip rule stays in Rust, subsets included), the version check catches a playlist changed since the page loaded, and the `if` is gone. Follow-up to ADR-027.

Closed without doing: polish or refactor, untouched since November.
