---
status: dropped
why: the content-addressed blob store means paths aren't replaced; same-audio duplicates are merged by dedup.
---

# Library keeps stale fact records when a file at a known FilePath is replaced

Moved from GitHub #52.
Labels: bug

Nothing prunes facts when the bytes at an ingested path change. Re-ingesting the path (for example a Bandcamp re-download that embeds album art) gives a second `ContentHash` with its own facts, and the old hash's facts stay, pointing at bytes that no longer exist. In a real library at least 11 tracks of one album have two hashes with the same `FilePath` (`.../Carbon Based Lifeforms - Interloper - 01 Interloper.flac`: `sha256:d1c39294e` and `sha256:20425a7d2`, the second with art). That caused 11 of 17 ambiguous results in a rekordbox import, and inflates counts, play history and playlist references.

Done when a hygiene command (`mdma library gc` or similar) reports hashes whose path is gone and hashes whose path now holds other bytes, and offers to move their facts to the current hash or retract them. Curation (role, energy, cues) should follow the audio, which the AudioHash tier of #55 (track identity tiers) would make automatic.

Closed without doing: the content-addressed blob store means paths aren't replaced; same-audio duplicates are merged by dedup.
