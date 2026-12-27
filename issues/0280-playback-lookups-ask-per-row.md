---
status: open
roadmap: listening
---

# Play-now, marks, the CLI and the TUI still ask the library per row

#279 gives the library a batch lookup (`LibraryRequest::ResolveTracks`) and moves Up next's edit (`resolve_for_queue_replace`) onto it. Every other path that resolves a list of hashes still sends one `get_track` per hash, about 15 ms each on stage2:

- `LibraryBackend::resolve_for_playback` (`components/mdma_client/src/library.rs`): the console's play-now, next and last (`projects/mdma-console/src/api/player.rs`, `api/mod.rs`), marks (`api/marks.rs`), the CLI's queue commands (`projects/mdma-cli/src/queue.rs`, `preview.rs`) and the TUI (`projects/mdma-tui/src/input.rs`, `queue_pane.rs`).
- `resolve_and_format_playlist` (`components/playlist_import`), when a playlist is written.

Adding a few tracks costs little, but adding a crate or a playlist of hundreds pays a request per row, as the edit did.

Done when these paths resolve through the batch request, with no per-row fallback, and a test in memory counts one library request for a list under the chunk size.
