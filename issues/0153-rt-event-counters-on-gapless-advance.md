---
status: dropped
why: diagnostics for a click hunt that isn't open; they come back with the next audible fault.
---

# RT event counters are only reported on flush, not on gapless advance

Moved from GitHub #153.
Labels: enhancement

Commit aee662c9 replaced logging in the PipeWire RT callback with atomic counters (`RtEvents`: scratch clamps, missing buffers, underruns). `report_rt_events` runs only on `PipewireOutput::flush` and on `Drop`, so during gapless playback nothing is reported for a whole session. When Joakim heard a click about every 2 s on the Fosi (track 17990c83), no report covered the period, and whether mdma-audio saw underruns stayed unknown.

Done when the counters are reported off the RT thread on every gapless advance and periodically while playing (every 10-30 s, only when non-zero), optionally exposed in the engine status for the CLI and console, and still never logged from the RT callback. Companion of #152.

Closed without doing: diagnostics for a click hunt that isn't open; they come back with the next audible fault.
