---
status: doing
roadmap: library
---

# An AIFF takes about a minute to ingest on a node

The beta tester (a node set up like stage2) finds ingesting her AIFFs slow, about a minute per track (Joakim, Ludwig 1464, 1466, 1471). The architect's trace (2026-12-27): the work itself is about 8–11 s per 6.5-minute AIFF, all on one thread at nice 19 (`flac -j1`, the hashes and checks in turn), even when nothing plays; the rest of the minute is unaccounted for, since the worker logs only a job's end. Likely places: the upload, a retry (30 s), queueing in a batch, the waveform wait.

Joakim chose (Ludwig 1469):
- **A:** log each ingest's phases (queue wait, hashes, encode, checks, budget), one line when a job starts and one per encode.
- **B:** the ingest worker's encoder takes its CpuBudget from the library's playback verdict: Full (`-j(cores−1)`, checks in parallel) while nothing plays, Quiet while a deck, a preview or a capture runs. Asked before flac and before the checks, never during a run; one job at a time stays.

Done when both are on stage2, an ingest there is measured idle and while playing (phases logged, no xruns), and the measurement says where the minute went. The architect's notes: the session scratchpad's `ingest-speed.md`, to be copied into `docs/design/` with the slice.
