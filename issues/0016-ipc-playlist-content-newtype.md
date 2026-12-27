---
status: dropped
why: the client APIs already guard it (0.18.1); no regression in months.
---

# IPC: PlaylistContent newtype as a compile-time playlist format guard

Moved from GitHub #16.

`LibraryRequest::PlaylistReplace { content: String }` accepts any string. Since 0.18.1 the client APIs (`mdma_client`, `library_ipc_client`) stop raw hashes being written to a playlist file, but the wire protocol still allows it, so a new client could bring the bug back.

Done when the protocol carries `content: PlaylistContent`, whose only constructor is `track_formatter::format_playlist_content`; the server still stores it as opaque text. File: `components/library_ipc_protocol/src/lib.rs` and its deserializers.

Closed without doing: the client APIs already guard it (0.18.1); no regression in months.
