---
status: done
---

# Binning or deleting a linked playlist leaves an orphan Bandcamp link

Moved from GitHub #123.
Labels: bug

After a linked local playlist is binned and purged, its entry stays in mdma-bandcamp's `/var/lib/mdma/playlist-links.json`, and `GET /api/bandcamp/playlists` still reports the Bandcamp playlist as `linked_to` it. "From Bandcamp..." offers only unlinked playlists, so it can't be imported again, and there is no unlink route. ADR-032 §8 and ADR-033 say delete drops the link and bin deactivates it (restore reactivates); that was deferred because mdma-bandcamp has no library event subscription.

Worse (comment, stage2, 2026-11-19): a new playlist with the binned one's name (`chill-openers`) picked up the old link and base, and sync treated every base item as a local deletion.

Done when bin parks the link with the bin entry, restore brings it back and purge drops it; an orphan link counts as unlinked; there is an Unlink action (source request, console route, button); and linking always resets the base. A fix was in progress on `feature/bandcamp-playlist-picker` at the time of the comment. Stage2 had two orphan links then: picker-test to soft-meditation, heavier to heavier.

Done: 54906da3 (prune orphans, unlink, fresh base). The lasting design is ROADMAP Priority 19.
