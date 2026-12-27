---
status: open
roadmap: rekordbox
---

# pioneer_import proptest: a 2 ms step after beat 2 fits a constant grid

`just test` fails now and then (a flaky proptest: the next run passed) on develop's code (seen 2026-12-25 on `feature/upnext-measure-address`, which changes no Rust): `components/pioneer_import/src/grid.rs` `a_beat_two_ms_off_makes_it_variable` with `first_ns=76586519, centi=18075, count=16, at=2, jump=2` (proptest seed `cc 2a01bb92…`; the regression-file line was reverted).

Likely the property, not `classify`: when every beat from `at` on moves by `jump`, a lattice with a shifted phase and a slightly different tempo can put all beats within 1 ms (beats 0–1 about 1 ms early, the rest about 1 ms late), so with 16 beats and a 2 ms step the grid really is constant within `BEAT_TOLERANCE_NS`. Decide which is wrong: the test's claim ("a beat 2 ms or more off is not constant") for steps the fit can split, or `classify` accepting it. Rekordbox's grid is the truth (#247).

Done when the property states what `classify` should do, the failing case is kept as a fixed test, and `just test` passes.

Seen again 2026-12-26 on `feature/utsikt-0.26` (no Rust change): `first_ns=2006375223, centi=8415, count=16, at=10, jump=-2` (proptest `cc f8d71933421ee35775260f80a4f37dff2cd7e874f3dd3d786959eb9e36d4aa28`), a later step and a negative jump, so the same doubt about the property holds for steps late in the grid.
