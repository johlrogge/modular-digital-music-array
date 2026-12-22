---
status: done
---

# dedup: re-check liveness under retire_gate before removing a merge loser's files

Moved from GitHub #91.
Labels: bug

`remove_retired_files` (`components/library_service/src/service/dedup.rs`) deletes the loser's blob and unused cover art after `merge_into` has released `retire_gate`, without the "still gone?" check that orphan cleanup (`remove_orphan_files_if_still_gone`) does. Risk is low, since requests are handled one at a time, but an out-of-band writer re-asserting the loser through the fact subscriber in between would leave a live track without a blob. Found reviewing phase 2 dedup (ADR-013).

Done when the post-merge removal takes `RetireGuard` and re-checks `is_live` per hash, as orphan cleanup does, with a test that re-asserts the loser between retire and removal and sees its blob survive.

Done: a75c3fbc (feat(library)!: archive merged duplicates' files instead of deleting them) / components/library_service/src/service/dedup.rs
