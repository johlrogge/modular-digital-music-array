---
status: open
---

# mdma search --key is stubbed; use parse_key_query like dj-workspace

Moved from GitHub #50.
Labels: bug

The CLI builds its `TrackQuery` with `key: None` ("key filter not yet wired up", `projects/mdma-cli/src/main.rs`), while dj-workspace's filter panel (`bases/bevy-app/src/filters.rs`, `build_track_query`) passes key text through `library_search::parse_key_query`, which supports `8A`, `8B+-1` and `8A~`. Done when `mdma search --key 8A~` filters the same way the GUI does.
