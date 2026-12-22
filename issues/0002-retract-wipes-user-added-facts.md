---
status: done
---

# library: retract filter can silently wipe user-added facts across sources

Moved from GitHub #2.
Labels: enhancement

`apply_fact_to_track` uses last-writer-wins without tracking the source. If the user asserts `Album="Custom"` after bandcamp asserted `Album="Old"`, and a bandcamp resync then retracts its own Album, the field is cleared and the user's value is gone. A `TODO` near the Retract branch in `components/library_service/src/service.rs` flags it.

Options: on retract of a single-valued field, re-apply the winning surviving assert; or keep per-source values in `IndexedTrackInfo` with a presentation policy ("user wins, else most recent source"). Done when a retract by one source leaves another source's value in place, with a test.

Done: 0490c847 (fix(library): value+source-matched fact retraction via FactAggregator (closes #96, #2)) / components/library_service/src/service.rs; e520d4dc (fix(library): project all writes through a single catch-up path) / components/library_service/src/service.rs (test retract_source_facts_keeps_second_sources_album)
