---
status: dropped
why: a 12-hex prefix collision among about 1k tracks is negligible.
---

# Playlist rewrite should check that short-hash tokens resolve uniquely

Moved from GitHub #42.
Labels: enhancement

`rewrite_playlists_replace_hash` (`components/library_service/src/service.rs`, used by `mdma track replace` since 0.23.0) matches playlist tokens by prefix to support legacy 8-char hashes. A short token that prefixes both the replaced track's hash and another track's gets rewritten to the replaced track without notice. The risk is low, since playlists now store full hashes, but the failure is silent corruption.

Done when a token shorter than a full hash is resolved against the library index first and rewritten only if it resolves to exactly the old hash; an ambiguous or unmatched token leaves the line alone and logs a warning with the playlist name and token. ADR-003's consequences mention this guard.

Closed without doing: a 12-hex prefix collision among about 1k tracks is negligible.
