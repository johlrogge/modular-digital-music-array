---
status: open
roadmap: library
---

# Album and artist counts come from library_projection, not the console's JS

`views.js` and `lists.js` group and count albums and artists in the browser (`groupAlbums`, `groupArtists`, `recentAlbums`, the tab counts `n[tab]`). CLAUDE.md says facts are folded only in `library_projection` and clients reuse it, never re-count. Found by the #262 design (Ludwig 1421, D7).

Done when the library answers albums and artists (with their counts) from its projection, and the console draws those instead of grouping the catalogue itself, with the counts tested in the projection.
