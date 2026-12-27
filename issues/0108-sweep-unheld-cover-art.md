---
status: done
---

# Sweep cover-art files that no live track holds

Moved from GitHub #108.

Since the ADR-013 amendment of 2026-11-17, dedup keeps any cover that is a live track's own or inherited (through `Replaces`) cover, and `cleanup_merge_orphans` archives leftovers of dedup lineages on the next pass. Never swept: covers left by ADR-004 `track replace` lineages, and by `Replaces` links whose source isn't `mdma-dedup`. They stay in `cover-art/` forever.

Done when a maintenance sweep (a CLI library command, or part of reindex-covers) archives every file in `cover-art/` no live track holds, using the same `effective_cover_art_path` rule and "lineage current" precondition as dedup's `cover_art_in_use`: one rule, no second check. Low priority; each file is a few kB.

Obsolete: superseded by the ADR-042 cover store, whose sweep (8e617d97) archives unreferenced covers; the legacy cover-art/ directory is retired by ADR-042 S2c (#173) instead of swept.
