---
status: dropped
why: an idea waiting for a design; not scheduled.
---

# Recordings: merge Tascam dual-level takes to recover clipped peaks

Moved from GitHub #184.

Joakim's idea (2026-12-05): the DR-40X's dual mode writes a second copy of a take a few dB quieter (only when recording to its card, so this is an import feature). Record a little hot and let MDMA patch in the quieter copy, gain-matched, wherever the hot one clipped, then normalize to the peak target. Not designed yet:

- Import: detect the pair on the card (check the dual-mode file naming) and link both takes as one recording, a main and a safety copy; today the second would likely arrive as a separate recording or stray take.
- Gain match from unclipped regions, not the nominal setting; the copies are sample-aligned.
- Merge runs of clipped samples with scaled safety samples and a short crossfade at each edge, rendered as a lossless master; originals untouched.
- Normalize only up, never down; export the merged master; the console shows how many clipped samples were recovered.

Related: #177, recordings export and normalize (0.50.x). Done when there is a design and a first slice to build.

Closed without doing: an idea waiting for a design; not scheduled.
