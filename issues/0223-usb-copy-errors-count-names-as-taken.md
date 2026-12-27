---
status: open
roadmap: rekordbox
---

# USB copy: a non-NotFound error makes every inbox name count as taken

Moved from GitHub #223.
Labels: bug

`slot()` in `projects/mdma-usb/src/drive_import/copy.rs` (around 110-118) treats every error other than `NotFound` as `Slot::Taken`, e.g. an inbox path that isn't a folder or can't be read. All 100 candidate names then count as taken, and the copy fails `Permanent` with a false "usb/a.flac and 99 other names for it are taken in the inbox" instead of a retryable I/O error.

Done when only an existing file counts as taken, any other error fails as `CopyError::Io` with its cause, and tests cover an inbox path that is a file and one without permission. (Found raising mdma-usb's coverage, 2026-12-15; the test was dropped rather than pin the wrong behaviour.)
