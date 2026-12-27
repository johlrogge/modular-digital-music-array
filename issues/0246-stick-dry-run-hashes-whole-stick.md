---
status: dropped
why: duplicate of #249 (its S1 and S4).
---

# Stick import dry run hashes the whole stick even with --only-playlist

Moved from GitHub #246.
Labels: enhancement

On stage2 (2026-12-20) with Joakim's rekordbox stick (873 files, 76 GB, read at 3-8 MB/s), `mdma rekordbox import <stick> --dry-run --only-playlist=chill-openers` hashed every audio file first: an estimated 6-14 hours with the node at 72% iowait, so checking one track that way was impractical.

Done when `--only-playlist` and any track selection limit hashing to the selected tracks, and a hash cache keyed by (path, size, mtime) on the node keeps repeated dry runs and imports from re-reading the stick. #249 plans the wider fix (its S1 makes the CLI dry run read nothing; S4 hardens the cache). Related: #226.

Closed without doing: duplicate of #249 (its S1 and S4).
