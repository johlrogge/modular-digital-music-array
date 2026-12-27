---
status: open
roadmap: onboarding
---

# beacon log_tail loses lines appended between backfill and follow

Moved from GitHub #210.
Labels: bug

`projects/mdma-beacon/src/log_tail.rs` reads the last N lines (`read_last_n_lines`), then follows from `seek(SeekFrom::End)`, so a line appended in between is never yielded. Found in the architect review of ADR-056 slice 5 (feature/tests-no-sleeps).

Done when the follow seeks to the length the backfill read, not to `End`, and `tails_appended_lines` drops its 150 ms sleep: consume the backfill, append inline, collect the new line.
