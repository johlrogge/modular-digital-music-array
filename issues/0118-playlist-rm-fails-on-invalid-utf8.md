---
status: dropped
why: low priority by its own text, untouched.
---

# playlist rm fails on a playlist file that isn't valid UTF-8

Moved from GitHub #118.
Labels: bug

Since ADR-033 P2, `PlaylistRemove`, `PlaylistBin` and `PlaylistDelete` go through `with_playlist`, which reads and repairs the playlist before binning it. An unreadable file (for example invalid UTF-8) now fails with `Internal`, where the old remove unlinked it. Nothing is lost, but such a playlist can't be removed from the console or the CLI, only over ssh.

Low priority. A possible fix without a special case: when the read fails, the bin move still moves the raw bytes; without a readable version there is no CAS, so only for `PlaylistRemove`, which carries no version. Discuss before building.

Closed without doing: low priority by its own text, untouched.
