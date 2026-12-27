---
status: done
---

# CLI: show plays from the local fact replica

Moved from GitHub #99.
Labels: enhancement

The CLI can't show plays (history and counts per track); checking a dedup run on stage2 meant counting `play` lines in the raw log. The CLI now keeps a local replica of each node's fact log (ADR-021), so it can show plays offline.

Plays must come from the same fold the library uses, `components/library_projection`: play events, `EventTimestamps`, the `Replaces` lineage that gives a merge winner its losers' plays, and short-key play lookup. No counting of its own in the CLI; whatever isn't public yet moves into `library_projection`, and `library_service` uses the same code.

Open: a `plays` or `history` command, a play count on listings, or both; and what to do when the replica is stale or missing (ask the library, or say the data is old).

Done: 81074844 (feat(cli): show play history from the local fact replica (#99)) / projects/mdma-cli/src/plays.rs
