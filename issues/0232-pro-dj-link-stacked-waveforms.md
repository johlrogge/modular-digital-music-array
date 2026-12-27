---
status: open
roadmap: cdj
---

# Pro DJ Link screen: all CDJ waveforms stacked, drawn with a mixer profile

Moved from GitHub #232.
Labels: enhancement

Joakim (2026-12-17): when the node listens to CDJs over Pro DJ Link, offer a screen with every CDJ's waveform stacked vertically, drawn with the ADR-054 spectrum and display profiles (e.g. `xone-92`), from Pro DJ Link events.

His clarifications:

- All playheads line up: one shared playhead line, each deck's waveform scrolling under it at its own position. A scrolling, zoomed-in view (like the editor's slice 1e), not an overview.
- Beat grids on every row (beat lines, bar and phrase emphasis), so alignment between decks is visible at a glance.
- One common zoom, by time, not beats, "so that we can see what is happening and adjust errors".
- A tutorial mode: compare the decks' beat phase and tempo and tell a learning DJ which way to nudge the jog wheel or move the pitch fader.

It needs the spectrum of what each CDJ has loaded: match it to the library (a stick exported from MDMA), else fall back to the CDJ's own waveform. Prior art: Joakim's `prodj` repo. Builds on slice 1e's scrolling renderer, slice 2's grid model and ADR-054 W5 (profiles per node). Not planned.

Kept in the 2026-12-26 sweep: Joakim says the vision changes to allow this screen (it clashes with VISION's "There is no DJ console" and "the node has no screen of its own" as written).
