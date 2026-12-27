---
status: open
roadmap: grid-editor
---

# Grid editor says why an import declined a track's grid

Split from #247.

When an import (rekordbox XML or a stick) writes no beat grid for a track, for example because its tempo reads as variable (`Problem::VariableTempo` in the import report), the console's grid editor shows only the bare `NO_GRID` text, "No beat grid for this track" (`projects/mdma-console/static/js/logic.js:978`). The DJ can't tell a track that was never analysed from one whose grid was declined, nor why.

Done when, for a track whose grid an import declined, the editor names the reason (for example "rekordbox grid declined: variable tempo"), and a track with no grid from any source still shows the plain text, with a test of both.
