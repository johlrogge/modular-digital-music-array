---
status: open
roadmap: metadata
---

# Library-side energy clear in one request

Moved from GitHub #119.
Labels: enhancement

`mdma_client::LibraryBackend::retract_energy` clears a track's energy by retracting each level 1-10 for each source in `energy_sources()` (user, rekordbox): up to 20 round trips per track, about 2,100 gateway requests for a console bulk clear of 100 tracks, and a failure on the second source leaves the first one's retracts done. It's correct and has one owner (console clear and the rekordbox import's "take 0★"), just chatty.

Done when the library clears in one request (`ClearFact { hash, kind: Energy }`, or `RetractFact` without a value) that snapshots the live assertions and runs `distinct_retractions` as `UnmarkTrack` does, one atomic batch per track, and only the body of `retract_energy` changes. It's a new IPC request against ADR-016, so an ADR-016/034 amendment comes first.
