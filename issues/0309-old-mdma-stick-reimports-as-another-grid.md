---
status: open
roadmap: rekordbox
---

# An MDMA stick exported before v0.69.0 re-imports as another grid

Found in the review of #308 (2026-12-29). Before v0.69.0, MDMA's stick export gave cdj-media a constant grid from the whole-ms first bar start. For a grid whose bar 1 is a fraction of a ms before 0 (Gloria: first downbeat at 1 845.6 ms, 130 BPM, bar 1 at -0.54 ms), cdj-media counted a beat at -0.15 ms onto 0 ms, on bar position 1. v0.69.0 exports the beats as rekordbox lists them (#308), but sticks exported earlier are still around. Importing one reads another grid: beat 0 at 0 ms, bar 1 there. The import retracts the shown grid, writes that one, and an adopted track's `CueOnBeat`s move a bar earlier (Gloria's cue at 461 ms ends up at 0, the one at 31 384 ms at 29 538).

Until this is fixed, the release notes say to re-export such a stick before importing it.

Done when the import recognises the old MDMA form, as `LegacyStickRebuild` does for pre-V3 grids (ADR-059 §8), and leaves the grid and the cues alone, or says that it found one and left it. The test that pins today's behaviour is `an_mdma_stick_of_gloria_from_before_v0_69_re_imports_as_another_grid` in `rekordbox_import::apply::enrich_tests`; it changes with the fix.
