---
status: open
roadmap: library
---

# Incremental fold forgets an entity's untracked facts if it isn't live yet

Moved from GitHub #98.
Labels: bug

Bulk projection and incremental catch-up can disagree. If an entity has only untracked facts (`FilePath`, `AddedAt`) where the bulk load ends, `project()` drops it as not live, and when a tracked fact arrives later `apply_fact` starts from `IndexedTrackInfo::new_empty`, losing `raw_file_path`, `blob_path` and `added_at`, which a bulk fold keeps. That contradicts ADR-011. It doesn't trigger today (ingest is one atomic `WriteFacts` with FilePath first, ACID serialises, merge carry writes to the live winner), but a future writer such as re-pathing a retired hash or a restore would hit it. The client replica (ADR-021) folds in bulk and isn't affected.

Done when `retain_live` and `project` keep non-live entries in a `dormant` map instead of dropping them, `apply_fact` revives from it before `new_empty`, and the fixture of `every_split_of_the_log_projects_the_same_tracks` (`components/library_projection`) is in ingest order with FilePath first, so the test covers the case (today it would fail at k=1).
