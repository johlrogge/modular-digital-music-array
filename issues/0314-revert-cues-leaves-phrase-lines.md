---
status: open
roadmap: grid-editor
---

# Y (back to rekordbox's cues) leaves the phrase lines as they were

Joakim on stage2 (Ludwig 1787, 2026-12-29): "if I press Y then the phraselines do not go back to how they were." Y reverts the cue adoption (#250 C4: it drops the cue edits made since `y`), but the phrase lines come from the grid, and a `tp`/`tb`/`p` edit stays. So after Y the cues are rekordbox's again while the lines still follow MDMA's grid edit.

To decide with Joakim: whether Y should also revert the grid edits made since `y` (one "back to rekordbox" for the track), or whether the grid gets its own revert key, and how the readout says whose grid it is.

Done when, on Gloria on stage2, after `y`, a `tp` and Y, the lines are where they were before `y` (or as Joakim decides), and `u` takes it back.
