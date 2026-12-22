---
status: done
---

# mdma search --key is stubbed; use parse_key_query like dj-workspace

Moved from GitHub #50.
Labels: bug

The CLI builds its `TrackQuery` with `key: None` ("key filter not yet wired up", `projects/mdma-cli/src/main.rs`), while dj-workspace's filter panel (`bases/bevy-app/src/filters.rs`, `build_track_query`) passes key text through `library_search::parse_key_query`, which supports `8A`, `8B+-1` and `8A~`. Done when `mdma search --key 8A~` filters the same way the GUI does.

Done: d6930ff2 (fix(cli): make search --key and --duration filter and reject bad values) / projects/mdma-cli/src/search.rs. `--key 8A~` is refused on purpose: the CLI and the GUI share `parse_key_query`, which takes `8A+-1` instead.
