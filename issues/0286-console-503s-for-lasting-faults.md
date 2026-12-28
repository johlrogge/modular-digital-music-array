---
status: done
roadmap: reliability
---

# Two console 503s are lasting faults

Since errors are split by cause (Ludwig 1307: "Try again in a moment." only where waiting can help; `feature/error-causes`), a 503 tells the user to try again soon and shows the player offline. Two console routes still send 503 for faults that waiting won't fix:

- `projects/mdma-console/src/main.rs` (around line 1513): a missing ffmpeg (`FfmpegNotFound`) is 503.
- `main.rs` (around line 630): every reboot gateway error is 503, whatever the cause.

Done when each answers by cause, as the shared policy in `src/api/mod.rs` does (a lasting fault behind the console is 502, a fault of the console's own is 500, a passing one 503/504), with a test per case. Found by the review of `feature/error-causes`.
