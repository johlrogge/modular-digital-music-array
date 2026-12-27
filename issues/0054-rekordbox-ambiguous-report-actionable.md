---
status: dropped
why: superseded by #234 for the stick import; the XML import gets maintenance only.
---

# rekordbox import: the ambiguous-track report is not actionable

Moved from GitHub #54.
Labels: enhancement

The import says ambiguous tracks "need manual resolution" but gives too little to do it (`projects/mdma-cli/src/main.rs`): candidates are bare hash prefixes; the artist and title shown are the Rekordbox side; the list is cut at `.take(3)` without saying so; the `MatchConfidence` is dropped (matched with `_`); and there is no way to resolve one. Ambiguous tracks are also silently left out of imported playlists, since `track_id_to_hash` is built only from `matched`.

Done when each candidate shows title, artist, album, duration, format and path; the confidence tier is shown; nothing is cut silently; a playlist import warns about excluded tracks; and there is some way to resolve, even a persisted `rekordbox-id -> content-hash` override file. This stays a fallback: most cases should resolve automatically through #55 (track identity tiers) and #52 (stale facts on replaced files).

Closed without doing: superseded by #234 for the stick import; the XML import gets maintenance only.
