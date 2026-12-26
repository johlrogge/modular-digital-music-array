---
status: done
---

# Playback output shows "auto (192000Hz)" while the sink runs at 48 kHz

Moved from GitHub #147.
Labels: bug

On stage2 (2026-11-30), `mdma playback get-output` reported `auto (192000Hz)` while the default sink was a Tascam DR-40X locked at 48 kHz, mdma-audio streamed at 44.1 kHz, and PipeWire resampled. The 192000 is a hardcoded default (`components/playback_engine/src/audio_config.rs:17`, "matches iFi HD USB Audio"). With `auto`, the console's output list, which holds only named sinks, shows nothing selected though a device plays. A hot 44.1 kHz master sounded scratchy through the resampler.

Done when `get-output` and the console show the effective sink, its current rate, and whether resampling is in effect (track rate differs from sink rate), or the real device is stored. Consider headroom before resampling, or a higher resample quality (the ADR-039 gain stage).

Done: aee662c9 (get-output shows the live rate and bit-perfect or resampled).
