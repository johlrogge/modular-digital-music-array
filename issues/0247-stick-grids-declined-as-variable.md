---
status: done
---

# Stick import declines constant-tempo grids as "variable" when the true BPM falls between hundredths

Moved from GitHub #247.
Labels: bug

Found on 2026-12-20 with "Understanding (Original Mix)" by Will You: BPM and key in MDMA, but no grid. All 363 PQTZ beats say 81.22 BPM, but rekordbox's real tempo is about 81.2166: (267953 − 520) / 362 = 738.765 ms per beat. Against 81.22 the beats drift up to 10.4 ms. pioneer_import `grid.rs:31` `tempo_set` re-anchors past 1 ms drift (11 anchors, all 81.22); rekordbox_xml `TempoSet::classify` (`lib.rs:344/374`, tolerance 5 ms at :236) returns `Variable { cause: OffGrid, worst 10.41 ms }`; rekordbox_import (`report.rs:176/203`, `grid.rs:224-230`) writes no grid and only reports `Problem::VariableTempo`. The editor just says "No beat grid for this track". The XML (`TEMPO Inizio=0.520 Bpm=81.22 Battito=3`) classifies the same track as constant.

The drift is about (0.005 / BPM) × duration: about 16 ms on a 4.5-minute 81 BPM track, 10 ms at 128 BPM, so long or slow tracks hit it routinely. Rekordbox's grid is the truth, so accepting a rounded 81.22 grid with 10 ms drift contradicts it.

Options, for Joakim: store tempo finer than hundredths (#205), deriving the period from the first and last beat; or treat steady drift that a tempo within ±0.005 BPM explains as constant, anchored mid-track (worst error about 5 ms). Either way, when an import declines a grid, the editor says why. Done when such tracks get a grid that puts beats where rekordbox does.

Done: c672337a (feat(grids): exact beat grids at rekordbox precision (ADR-069 S1, S2)), 65e41582 (fix(grids): fit steady stick grids within 0.75 ms (#247)) / components/pioneer_import/src/grid.rs (test understanding_is_constant_and_every_beat_is_reproduced)

The editor saying why a grid was declined is split into #259.
