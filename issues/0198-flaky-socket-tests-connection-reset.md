---
status: open
roadmap: development-workflow
---

# Flaky tests: connection reset in stream_client and transfer download tests

Moved from GitHub #198.

Seen on 2026-12-07 on the laptop with two worktrees building at once; each failed once and passed on rerun, untouched by the branch under test:

- mdma-playback `stream_client::tests::requests_work_again_after_the_source_restarts`: nng "Connection reset";
- mdma-cli `transfer::download_tests::a_206_starting_elsewhere_discards_the_partial_file`: `ConnectionReset`.

Both likely race a server teardown or restart, or a fixed port under load. Done when the race is found and fixed (an explicit ready or closed signal instead of timing, an ephemeral port, the fake server finishing its write before closing), never by retrying or loosening.
