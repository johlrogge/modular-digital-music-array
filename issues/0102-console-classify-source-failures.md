---
status: done
---

# Console: classify source (bandcamp) failures as 503/502 like library and playback

Moved from GitHub #102.
Labels: enhancement

`source_request_or_error` (`projects/mdma-console/src/main.rs`) answers 500 for every source failure, while library and playback routes classify theirs (ADR-026 amendment A7): 503 unreachable, 502 refused or unexpected, 422 input refused.

Done when `SourceResponse::Error` maps to 502 and transport errors to 503 through the same `api::Failure` path, and the legacy handlers in main.rs that make blocking NNG calls inside async handlers go through `gw()` instead. Related: #120 (legacy /bandcamp/* errors).

Done: de687664 (feat(console): add generic /api/sources routes behind describe guard) / projects/mdma-console/src/api/sources.rs
