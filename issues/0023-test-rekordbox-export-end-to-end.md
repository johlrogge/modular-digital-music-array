---
status: dropped
why: the rekordbox XML path gets maintenance only (ROADMAP).
---

# Test mdma rekordbox export end to end

Moved from GitHub #23.

The three tests from the 0.19.2 hash-format fix call `build_hash_to_location` directly. If the call site in `handle_rekordbox_export` (`projects/mdma-cli/src/main.rs`) went back to an inline single-key map, they would still pass.

Done when a test runs `handle_rekordbox_export` in a temporary directory with two playlists, one with full hashes and one with short hashes, and checks that `rekordbox.xml` has both playlist nodes filled with their tracks' `<TRACK>` location refs.

Closed without doing: the rekordbox XML path gets maintenance only (ROADMAP).
