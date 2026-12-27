---
status: dropped
why: polish of the CLI view; the console is the listening app.
---

# Narrow-terminal and empty-value tests for the view subset path

Moved from GitHub #10.

The tests in `components/track_formatter/src/lib.rs` cover 80-120 columns with full metadata. Done when they also cover terminals of 30 columns or fewer, tracks with empty or missing artist, title or duration, and CJK or emoji titles (see #11, corsett counts chars).

Closed without doing: polish of the CLI view; the console is the listening app.
