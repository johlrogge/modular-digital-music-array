---
status: open
roadmap: listening
---

# Symphonia seek reports the requested, not the reached, position

Moved from GitHub #135.
Labels: bug

`audio_decoder::AudioSource::seek` on the symphonia backend (`components/audio_decoder/src/lib.rs`, around 209-221) returns `Ok(position)` for the requested position, though symphonia lands on a packet boundary at or before it, and the decoder isn't reset. Reported positions and segment indexes are slightly off after every seek, for every format except integer-PCM AIFF (MDMA's own frame-exact backend since ADR-037 phase 4b).

Done when the seek uses `SeekedTo::actual_ts`, calls `decoder.reset()`, decodes and drops `target - actual` frames so the next sample is the target, and reports the reached position. Tested with the existing seek-exactness pattern (frames 0, 1, 1023, 1024, 4095, …) on FLAC, MP3 and WAV; MP3 and AAC may need a tolerance for encoder priming.
