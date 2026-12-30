---
status: done
roadmap: rekordbox
---

# tp and tb at a position with no listed beat pick a hidden beat

Found by reading the code in #250 (2026-12-29), not yet run. On Gloria (130 BPM, the grid's beat before 0 at -1.15 ms, unlisted; first listed beat at 460 ms), `tp` at 0:00 sends `at_ms: 0`, and the node's `Shift::Phrase` (`projects/mdma-console/src/api/grid.rs:416`) picks `grid.nearest_beat_number(0)`: the unlisted beat. The phrase then starts on a beat the editor doesn't show, and the beat at 460 ms becomes beat 2 of the phrase, with no warning. `tb` does the same through `with_bar_start_at`. `m` (cues) uses `nearest_beat_on_track`, which gives 460.

Joakim (1785): after v0.69.0. Which beat `tp`/`tb` should take is still his call; the proposal is the beat the editor shows, as `m` does.

Done when `tp` and `tb` at a position with no listed beat under it act on the beat the editor shows (or whatever Joakim decides), proved by a test on a Gloria-like grid.

Done (2026-12-30): `B` (bar 1 here) and `tb` (bar start here) snap to `nearest_beat_on_track`, the rule cues and phrase starts use (c3caa456). Two tests in `api/grid.rs` on a grid with the beat before 0 at -1.153 ms, each starting from another beat 1, failed with the old snap (beat 1 on 3 and on -1) and pass. Not yet on stage2 (Pis off the network); goes with #305 S1.
