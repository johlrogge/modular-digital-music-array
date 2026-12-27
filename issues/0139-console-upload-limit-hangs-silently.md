---
status: done
---

# Console upload: 500 MiB limit per batch, hangs silently

Moved from GitHub #139.
Labels: bug

Uploading 7 AIFFs at once on stage2 stayed on "Uploading 7 files…" forever: 6 files (466 MiB) landed in `/music/inbox`, the 7th never did, and nothing was ingested or logged. `addmusic.js` sends all files in one multipart request, and `DefaultBodyLimit::max(500 * 1024 * 1024)` (`projects/mdma-console/src/main.rs`) applies to the whole request. `upload_file` swallows the `next_field` error in its `while let Ok(Some(field))` loop, buffers each file in RAM with `field.bytes()`, and logs nothing.

Done when:

- the client sends one request per file, with progress and a clear per-file error (including "too large");
- the server streams each field to disk, limits per file (sized for long 24-bit/96 kHz AIFFs), surfaces multipart errors, and logs uploads and failures;
- a partial batch leaves the landed files ingestable;
- the upload view hides Bandcamp's in-flight FLACs in the inbox or labels them "from Bandcamp", and "ingest all" during a sync doesn't race Bandcamp's auto-ingest.

Done: 318a40ee (one streamed PUT per file, per-file "too large").
