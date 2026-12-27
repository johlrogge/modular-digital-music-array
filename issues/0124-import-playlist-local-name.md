---
status: dropped
why: harmless by its own text or has a workaround; untouched.
---

# import-playlist takes the Bandcamp slug; the local name gives a 404

Moved from GitHub #124.
Labels: enhancement

`sudo mdma source bandcamp import-playlist --dry-run november` fails with "item not found: november" (a 404 on `.../playlist/november`): the Bandcamp slug is `november-2`, the local playlist `november`, and users type the local name, especially for a linked playlist.

Done when a local playlist name is accepted (a linked one uses its link's source), or a 404 suggests matching slugs from the fan's playlists ("did you mean november-2?"). While there: the first dry-run printed job id 117639116095489, the same as the sync job just before it; later ids incremented normally. Possibly stale job status.

Closed without doing: harmless by its own text or has a workaround; untouched.
