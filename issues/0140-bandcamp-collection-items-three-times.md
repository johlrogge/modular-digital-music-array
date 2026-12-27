---
status: dropped
why: harmless by its own text or has a workaround; untouched.
---

# Bandcamp sync: collection fetch returns each item three times

Moved from GitHub #140.
Labels: bug

The first full sync on stage2 (2026-11-24) logged "Found 720 items" with 240 new; the fan page says 241. Each purchase appears three times in what `get_collection` returns, likely a paging bug in `components/bandcamp_api/src/client.rs` (`get_collection`, `fetch_remaining_items`). It is harmless for downloads, but it triples the blocking library IPC in `drop_items_known_to_library`, skews log totals, and the same bug could drop items.

Also check:

- the missing 241st item (pre-order, hidden, subscription, not downloadable, or lost by paging);
- two Carbon Based Lifeforms – World Of Sleepers tracks that logged `Library ingest returned failure … No such file or directory`, and the later "Duplicate content hash" burst for that album;
- `/bandcamp/status` reporting `downloads_active: 240` after the sync finished.

Done when the collection is de-duplicated by item id, paging never refetches (with a test of overlapping pages), and the unique count is logged.

Closed without doing: harmless by its own text or has a workaround; untouched.
