---
status: dropped
why: polish of the CLI view; the console is the listening app.
---

# Golden-file byte lock for search and view output

Moved from GitHub #9.

`search_render_unchanged_from_all_columns` only checks that two paths agree, which can't catch a change between releases. Done when a fixture holds the exact output bytes for a known input and is updated on purpose when the output should change. Files: the tests in `components/track_formatter/src/lib.rs`, plus a fixtures directory.

Closed without doing: polish of the CLI view; the console is the listening app.
