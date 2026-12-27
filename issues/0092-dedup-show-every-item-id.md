---
status: dropped
why: polish or refactor, untouched since November.
---

# dedup: show every ItemId of a group member in the confirmation listing

Moved from GitHub #92.
Labels: enhancement

A merged track holds the union of its members' ItemIds, but `DedupMember.item_id` (library_ipc_protocol, built in dedup.rs) carries only the last-asserted one, so deciding on a `DifferentItemIds` group hides a member's other purchases. Found reviewing phase 2 dedup (ADR-013).

Done when `DedupMember` has `item_ids: Vec<String>`, sorted, from `IndexedTrackInfo::item_ids()`, and `mdma library dedup` shows them all. It's a protocol change, so per ADR-004 gateway, library, console and CLI deploy together.

Closed without doing: polish or refactor, untouched since November.
