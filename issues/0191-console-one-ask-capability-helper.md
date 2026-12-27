---
status: dropped
why: a small refactor; ask_capture is already gone.
---

# Console: one ask_capability helper for every source capability

Moved from GitHub #191.

mdma-console has three near-copies of "ask the source with capability X": `ask_source` (`sources.rs`), `ask_recordings` (`api/recordings/mod.rs`) and `ask_capture` (`api/capture.rs`). Each finds the source by capability, wraps the request, picks `gw` or `gw_with(timeout)`, and maps the answer.

Done when one `ask_capability(state, capability, wrap, no_source, timeout, read)` replaces them, with the differences as parameters: the `no_source` sentence and reason, capture's mapping of `CaptureResponse::Error` to a refusal, and capture's extra gateway probe `gw(state, |_| ())`, which opens a second connection on every request (two a second with the 1 s status poll) and should go away. Not blocking.

Closed without doing: a small refactor; ask_capture is already gone.
