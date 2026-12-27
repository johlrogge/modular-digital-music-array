---
status: dropped
why: untouched since 0.19; the TUI is not the direction (console plus remote).
---

# TUI usability brainstorm: keybindings, focus, contextual help, command palette

Moved from GitHub #17.

Joakim's notes from the 0.19.0 release window. Brainstorm first; done is a redesign brief that splits into smaller issues per area:

- Keybinding consistency: `p` does different things in the playlist view and elsewhere. Harmonise, or document the context-sensitive ones.
- `?` help is global; it should show the focused pane's keys.
- Nothing shows which pane has focus.
- Every keybinding action should also be reachable from the `:` command palette.

Helix and Kakoune conventions are the nearest reference.

Closed without doing: untouched since 0.19; the TUI is not the direction (console plus remote).
