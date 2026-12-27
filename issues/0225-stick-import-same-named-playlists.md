---
status: open
roadmap: rekordbox
---

# Stick import: same-named playlists can't be chosen separately

Moved from GitHub #225.
Labels: bug

A playlist's selection id is its path (`components/rekordbox_import/src/selection.rs:28` and `:108`). Two playlists with the same path, e.g. sibling "Warm" playlists, or since cdj-media 0.5.0 a "Warm" moved to the top level by `PlaylistMoved` next to a real top-level "Warm", share one id. Choosing one chooses both, and `resolve_playlist_names` dedups the ids, so the person is never told. `plan_playlists` (`report.rs:696-741`) already reports flattened-name collisions as `playlist-name-collision`.

Done when the selection is keyed on cdj-media's node id (`PlaylistId`), the path is only the label, and each of two same-named playlists can be chosen alone.
