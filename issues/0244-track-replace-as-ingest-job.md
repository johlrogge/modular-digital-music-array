---
status: open
roadmap: library
---

# Track replace runs as an ingest job, not on the library's request thread

Moved from GitHub #244.
Labels: enhancement

Found in the #241 review. Every inbox ingest is now accepted at once and runs on the ingest worker, but `track replace` still stores its file synchronously through `ingest_file_internal` on the single library IPC thread. A large FLAC replacement can time out and stall every other library request, and an AIFF or WAV replacement is refused with `ConversionPending`.

Done when the replacement runs as a job with a continuation, e.g. `Job { then: AfterStore::Replace(old_hash) }`: on `Stored` the worker runs the carry and merge, and the outcome appears in the listing. `TrackReplaced` becomes pending-like (a protocol change), and `ConversionPending` and the worker's unreachable arm go away.
