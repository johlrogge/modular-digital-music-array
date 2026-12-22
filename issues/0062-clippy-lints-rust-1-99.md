---
status: done
---

# Clean up clippy lints flagged by the Rust 1.99 toolchain

Moved from GitHub #62.
Labels: enhancement

Since rustc 1.99.1 (c50d54a), clippy with all targets fails on untouched code in `music_primitives`, `track_formatter`, `library_service`, `library_search`, `audio_transcoder`, `mdma-bandcamp`, `mdma-cli` (`&hash` borrows in `println!`) and `mdma-console` (`sort_by`). CI doesn't gate on clippy, but a run stops at the first failing crate, so it can't confirm that a changed crate is clean.

Done when these lints are fixed; then consider gating CI on clippy.

Done: 4cfb2e37 (chore(lint): fix Rust 1.99 clippy lints across workspace), 91ac416e (chore(lint): fix remaining clippy lints in bevy-app and mdma-cli tests); `just lint` (-D warnings) clean on develop 2026-12-22.
