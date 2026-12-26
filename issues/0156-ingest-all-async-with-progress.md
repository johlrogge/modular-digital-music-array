---
status: done
---

# Ingest all should run async and report progress through the inbox

Moved from GitHub #156.
Labels: enhancement

`IngestAll` is one blocking library request. The console client times out after 5 s (nng default, `nng_transport` DEFAULT_TIMEOUT) and the gateway waits 10 s for the library (`SERVICE_RECV_TIMEOUT`, mdma-gateway `main.rs` around 109); a few dozen FLACs take longer. The console then shows "Couldn't ingest" while the library keeps going, and the serial library loop makes the next inbox listing and per-file requests time out too (they still run later).

Done when `IngestAll` answers at once (accepted, N files) and ingests in the background like the AIFF conversion worker, and progress and outcomes ("Recently ingested", failures) show through the inbox listing that the Add music page already polls.

Done: 0864eff0 (#241, every ingest runs on the worker).
