---
status: done
---

# Remove a single sample track from an album

Moved from GitHub #26.
Labels: enhancement

Joakim has an album with one promo or intro track he will never play and wants to remove just that track, keeping the rest. Today it may be possible with `mdma fact retract` if one finds the entity and knows which facts to retract, which is not a usable curation step.

Done when "remove this track" is one action in the CLI and the console. To decide first: does removed mean hidden or the facts retracted (Joakim leans to retracting); does the entity stay as a tombstone; does the system recognise the same content if it comes back, for example from a bandcamp resync; and how "removed" differs from "superseded" by a better version. Related: #1 (bandcamp retract scope), #27 (library layers).

Done: 4bb4d710 (feat(library): track lifecycle — replace, soft-delete, restore, orphans) / projects/mdma-cli/src/main.rs; d31c9248 (feat(library): track bin with purge, and mdma bin across kinds) / projects/mdma-console/src/api/track_bin.rs; fac09e0f (feat(console): one Bin page for tracks, playlists and recordings) / projects/mdma-console/static/js/lists.js
