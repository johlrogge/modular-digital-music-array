---
status: done
---

# bandcamp: queue_item_forcibly swallows retract and cache errors

Moved from GitHub #3.
Labels: enhancement

`queue_item_forcibly` in `projects/mdma-bandcamp/src/service.rs` logs a warning and continues when the retract or the cache eviction fails. A failed retract lets the re-ingested facts mix with the old ones, giving mixed Album/Title state.

Done when a retract failure fails the resync and reaches the IPC caller as an error. A cache-eviction failure may stay non-fatal, but is surfaced so the user can rerun.

Done: 58f5bfb7. A failed retract now refuses the resync as SyncFailed; cache eviction stays best-effort, which the issue allowed.
