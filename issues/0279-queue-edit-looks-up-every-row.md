---
status: done
---

# An Up next edit asks the library about every row, one request each

`POST /api/queue/edit` resolves every hash of the new queue through `resolve_for_queue_replace` (`components/mdma_client/src/library.rs`), which asks the library for each one with its own `get_track` request, one after the other. On stage2 a request with one `get_track` (`GET /api/tracks/<hash>/timeline`) answers in about 23 ms, against about 8 ms for `GET /api/player` (2026-12-25, 40 samples), so a lookup costs about 15 ms: about 15 s for an edit of 967 rows, as Up next's measurement saw (#274: its first run on stage2 spent about that per edit at 967 rows), and about 150 s at 10,000. Every edit pays it, a one-row move or a remove too, since an edit sends the whole queue.

Found by #274's measurement, whose 10,000-row step can't finish while an edit takes longer than its 120 s call timeout.

A fix must keep what `combine` checks (`components/mdma_client/src/queue_resolve.rs`): a hash that names one track in Up next and another in the library is refused (`AmbiguousAcrossQueueAndLibrary`), so the queue alone can't answer for a prefix. For example: a full canonical hash already in Up next needs no lookup (it can name nothing else), while a prefix still asks both; or the library answers all the hashes in one batch request.

Done when an edit's cost does not grow with a request per row, measured on stage2 at 967 and 10,000 rows, and the ambiguity check still holds (its tests pass).

## Done (2026-12-25, `feature/queue-batch-resolve`, develop 2bdd381f)

`LibraryRequest::ResolveTracks`, at most 1,000 hashes a request, answered by the library and the stub through `library_projection::resolve_tracks`, which indexes the catalogue once per batch; the queue side is indexed once per edit too (ADR-026, amendment 2026-12-25). `combine` and its tests are unchanged. Measured on stage2 after deploying the gateway, library and console (devops, `POST /api/queue/edit`):

| Rows | Edit | Library requests (console log) | Before |
|---|---|---|---|
| 967 | 0.10 s | 1 | about 15 s |
| 10,000 | 1.11 s | 10 | about 150 s (estimated) |

Play-now, marks, the CLI's other commands and the TUI still look up per row: #280.
