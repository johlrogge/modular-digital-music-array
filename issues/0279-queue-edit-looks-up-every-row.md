---
status: open
---

# An Up next edit asks the library about every row, one request each

`POST /api/queue/edit` resolves every hash of the new queue through `resolve_for_queue_replace` (`components/mdma_client/src/library.rs`), which asks the library for each one with its own `get_track` request, one after the other. On stage2 a request with one `get_track` (`GET /api/tracks/<hash>/timeline`) answers in about 23 ms, against about 8 ms for `GET /api/player` (2026-12-25, 40 samples), so a lookup costs about 15 ms: about 15 s for an edit of 967 rows, as Up next's measurement saw (#274: its first run on stage2 spent about that per edit at 967 rows), and about 150 s at 10,000. Every edit pays it, a one-row move or a remove too, since an edit sends the whole queue.

Found by #274's measurement, whose 10,000-row step can't finish while an edit takes longer than its 120 s call timeout.

Done when an edit's cost does not grow with a request per row (for example: resolve only the hashes that are not already in Up next, or one batch request), measured on stage2 at 967 and 10,000 rows.
