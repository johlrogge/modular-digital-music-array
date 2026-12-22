---
status: done
---

# rekordbox enrich: the idempotency guard is racy, and MemoryCue push isn't idempotent

Moved from GitHub #47.
Labels: bug

`mdma rekordbox import --enrich` skips facts that are "already current" by reading `get_track`, but the projection updates asynchronously from the ACID `FactsAsserted` subscriber, not in the `WriteFact` handler. A rerun before it catches up writes the facts again. The projection pushes `MemoryCue` unconditionally, so a raced duplicate becomes a duplicate cue and a duplicate `<POSITION_MARK>` on export. The window is sub-second. All writes do go through ACID (ADR-001 holds).

Done when applying the same cue fact twice gives one projected cue, with a test. Afterwards, optionally, `WriteFact` can apply to the projection synchronously; that touches the subscriber's cursor and needs its own design.

Done: 5eafae18 (fix(library): match retracts on source identity and declare Bandcamp origin on ingest) / components/library_service/src/service.rs (push_unique, now in components/library_projection/src/lib.rs; test equivalence_retract_rebuilds_styles_and_cues_without_duplicates_all_paths); e520d4dc (fix(library): project all writes through a single catch-up path) / components/library_service/src/service.rs
