---
status: dropped
why: not blocking, by its own text.
---

# Inbox: sweep folders left empty by non-audio deletes

Moved from GitHub #195.

On stage2 (develop 2e553a01, 2026-12-06): emptied inbox folders are removed only when an audio file leaves the inbox. An album folder keeps its `cover.jpg` or `.nfo` after Ingest all, and when the user then deletes those over SMB, the empty folder lingers until some later audio operation passes through it. (`.DS_Store` is vetoed by mdma-share.)

Options: the inbox walk removes empty subfolders older than about a minute, never the root, with an injected clock for deterministic tests (the age guard avoids racing a Finder copy); or the console shows "N folders hold only non-audio files" with a confirmed "Clean up". User files are never deleted automatically.

Done when empty folders no longer linger. Not blocking 0.55.0.

Closed without doing: not blocking, by its own text.
