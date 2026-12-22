---
status: done
---

# Console: map legacy /bandcamp/* source errors with source_failure_status

Moved from GitHub #120.
Labels: enhancement

The older Bandcamp handlers in `projects/mdma-console/src/main.rs` answer a flat 500 for every source error. ADR-032 phase 4 added `source_failure_status(&SourceError) -> StatusCode` in `api/mod.rs`, next to `library_failure_status` and `playback_failure_status`, mapping exhaustively to 401/409/422/429/404/502.

Done when the legacy handlers use it, so a rate limit or expired login reaches the browser as 429 or 401. Do it when the Bandcamp settings move to the new UI. Related: #102 (classify source failures).

Done: de687664 (feat(console): add generic /api/sources routes behind describe guard) / projects/mdma-console/src/main.rs
