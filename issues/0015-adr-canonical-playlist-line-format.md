---
status: dropped
why: the client APIs already guard it (0.18.1); no regression in months.
---

# ADR: canonical playlist line format, with track_formatter as its only producer

Moved from GitHub #15.

Done when an ADR in `docs/adr/` records:

- the format `{12hash}  {Artist} - {Title}  [duration]`;
- `track_formatter::format_track_line` and `format_playlist_content` as its only producers;
- the server treating IPC `PlaylistReplace { content: String }` as opaque text;
- the 12-char hash being structural, since `format_track_line` bypasses corsett (#12);
- the open question of a `PlaylistContent` newtype on the wire (#16).

Closed without doing: the client APIs already guard it (0.18.1); no regression in months.
