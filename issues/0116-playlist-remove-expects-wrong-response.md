---
status: open
roadmap: library
---

# library_ipc_client::playlist_remove expects PlaylistContent but gets Pong

Moved from GitHub #116.
Labels: bug

`playlist_remove` in `components/library_ipc_client/src/lib.rs` expects `LibraryResponse::PlaylistContent`, but the library answers `PlaylistRemove` with `Pong`, so every caller gets "Unexpected response". `mdma_client/src/library.rs` wraps it. Since ADR-033 `PlaylistRemove` bins, and new clients should send `PlaylistBin {name, version}`, which returns the bin id.

Done when the wrapper accepts `Pong`, or is removed and its callers use `PlaylistBin`.
