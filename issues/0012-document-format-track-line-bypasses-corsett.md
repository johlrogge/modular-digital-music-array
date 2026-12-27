---
status: done
---

# Document that format_track_line bypasses corsett, so the 12-char hash is structural

Moved from GitHub #12.

The 12-char hash in playlist lines holds because `format_track_line` calls `short_hash` directly in `format!()`, not because of corsett: `FreeText` would shrink under width pressure if it went through `resize_columns`. The real guarantee is that the playlist serializer never calls `resize_columns`.

Done when the doc comments on `format_track_line` and `format_playlist_content` in `components/track_formatter/src/lib.rs` say so, and say that `NonShrinkableHash` states intent at the type level rather than enforcing it.

Done: the module doc in track_formatter/src/lib.rs says so.
