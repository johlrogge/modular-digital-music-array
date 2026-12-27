---
status: dropped
why: untouched since 0.19; the TUI is not the direction (console plus remote).
---

# TUI has low contrast on Apple Terminal's default profile

Moved from GitHub #18.

On Terminal.app's default profile the TUI is low-contrast and its colours drift; Joakim: "the color scheme looks like a CGA graphics display". The palette seems to lean on ANSI primaries and on profile customisations.

Done when the TUI reads well, without profile changes, in the default profiles of Terminal.app, iTerm2 and gnome-terminal, light and dark: audit the colours in use, use truecolor where available (ratatui supports it) and pick contrast-safe values. Related: #17 (TUI usability brainstorm).

Closed without doing: untouched since 0.19; the TUI is not the direction (console plus remote).
