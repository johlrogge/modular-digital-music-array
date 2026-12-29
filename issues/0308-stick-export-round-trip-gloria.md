---
status: doing
roadmap: grid-editor
---

# MDMA's stick of a grid whose first downbeat is off whole ms reads back as another grid

Found building the #250 review fixes (2026-12-29), with a test that was left out because it fails. Gloria's grid as the stick import gives it: beat 0 on the first downbeat at 1 845.6 ms, 130 BPM, bar 1 at −0.54 ms. MDMA's stick export (`pioneer_export::mapping::map_grid`) gives cdj-media a constant grid from the whole-ms first bar start, 1 846 ms, in hundredths. cdj-media fills the beats before it back to 0 ms and puts one at 0 ms on bar position 1 (1 846 − 4 × 461.54 = −0.15, which rounds to 0). Read back, the stick's first downbeat is 0 ms, not 1 846, so the import sees another grid with another beat 0 ("edited in rekordbox") and writes it, which moves the cues on beats by a bar (#304).

This predates #250: the export named 1 846 ms before it too. Rekordbox's own PQTZ of the track starts at 461 ms on beat 2.

Done when a stick MDMA exports of such a grid lists rekordbox's beats (no beat before 0 ms that rounds to it), and importing it back writes nothing. The test was `an_mdma_stick_of_gloria_imports_back_as_nothing` in `rekordbox_import::apply::enrich_tests`. It may need a cdj-media change; that repo is Joakim's, so the operator raises it.
