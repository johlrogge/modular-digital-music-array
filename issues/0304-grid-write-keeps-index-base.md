---
status: open
roadmap: grid-editor
---

# A rekordbox grid write keeps the shown grid's index base when user cues sit on it

Found designing #250 C4 (2026-12-28). A user `CueOnBeat` names a beat number. When a rekordbox import rewrites a track's grid with another index base (ADR-069 §7, `beat_base_shift`, reported but not handled), every such cue moves by whole beats. Adopting rekordbox's cues (#250 C4) makes far more cues `CueOnBeat`. The JOHLYROGER report (2026-12-28) found 0 of 572 same-grid tracks with a shift, so nothing is affected today.

Done when a grid write either keeps the index base or renumbers the user's cues with it, and a test shows a user cue staying at its ms. This is needed before a bulk adoption (C4 S4).
