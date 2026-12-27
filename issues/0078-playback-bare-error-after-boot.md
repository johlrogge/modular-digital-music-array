---
status: dropped
why: seen once on 0.30, not reported again.
---

# mdma-playback logs a bare "Error:" right after boot

Moved from GitHub #78.
Labels: bug

On mdma-stage (2026-11-02, 0.29.0/0.30.0), about 15 s after boot `/var/log/mdma-playback/current` has a line that is only `Error:`, after the normal startup lines. Probably a startup-order error (pipewire or the library not ready yet) logged through a formatter that drops its text, or an empty error chain.

Done when the line carries the error's text, and a retryable ordering error is logged at info or warn with context. Related: #114 (playback exits when a socket isn't listening yet).

Closed without doing: seen once on 0.30, not reported again.
