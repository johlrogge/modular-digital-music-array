---
status: open
roadmap: bandcamp
---

# Long source operations (sync) should be async with progress

Moved from GitHub #81.
Labels: bug

`mdma source sync bandcamp` always times out in the CLI: `nng_transport::DEFAULT_TIMEOUT` (5 s) covers the whole REQ/REP request, and a sync takes longer. An idle timeout can't be built on a single reply. Worse, the gateway handles requests on one thread and waits up to 10 s for a source, so a long source request stalls all traffic, playback included (#84).

Done when:

- `SourceRequest::Sync` and other long operations answer at once with `Started { job_id }` or `AlreadyRunning`, and the work runs in mdma-bandcamp's background worker;
- a status request reports phase, items done and total, current item, last error and finished;
- the CLI polls with short requests, shows progress, gives up only after an idle timeout (for example 60 s), and has `--no-wait`;
- the gateway is never blocked longer than one short request.

Short operations such as `GetPlaylist` (1-2 s for 64 tracks) may stay synchronous with a 30 s CLI timeout. The gateway parses `SourceRequest`/`SourceResponse`, so gateway, source and CLI ship together. Check on hardware whether a sync still completes after the CLI gives up.
