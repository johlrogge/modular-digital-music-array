---
status: open
roadmap: console-utsikt
---

# Console plugin points: pages declare a menu item and shortcut; conflicts detected; keys customisable

Moved from GitHub #243.
Labels: enhancement

Joakim (2026-12-19), on making DJ tools (beat grid editor, rekordbox, Bandcamp) console plugins: there is nowhere to fit the editor in an existing view; it is its own page with a Back to the library. So the extension point for such a tool is a page the console navigates to (Back returns to where you came from), plus what opens it:

- a menu item (where, e.g. a track row's ⋯ menu, and its label) and a default shortcut for the action.

The console collects every contribution, built-in and plugin; shows shortcut conflicts instead of letting one win silently; and lets the user rebind shortcuts within the keyboard rules (no frequent action on `[ ] { } \ | ~` or backtick).

Context: ADR-038 §6.5 (plugins are void packages tagged `mdma-plugin`), ADR-049 (Proposed, extension points), #206. Plan: a brainstorm and an ADR-049 amendment once the beat grid editor (ADR-067) has shipped; not now.
