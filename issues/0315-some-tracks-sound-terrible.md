---
status: doing
roadmap: listening
---

# Some tracks sound terrible when played

Joakim (2048, 2026-12-31): "Some files, probably mp3s sound terrible. Examples: tixotrop and strumpbyten". Asked in 2063 which Pi, what it sounds like and where he heard it. My session can't reach a Pi until it starts again on the network, so the first pass is the code: the MP3 decode path in `playback_engine` (Symphonia) and how samples reach PipeWire.

Joakim (2063): heard on `dudemusic.local`, played by its own deck; it sounds "scratcy roboty", which he thinks is MP3 decoding. Read-only ssh there is OK once he gives the sandbox access to it.

Joakim (2069): dudemusic is the beta tester's node, like production: updated only through its Updates page, never by a deploy recipe.

Done when the cause is found on the tracks named and fixed, proved by a test that fails on it before the fix, and the tracks sound right on the node.

## Likely cause (read from the code, 2026-12-31, not yet run)

The resampler takes only whole chunks, and is fed short ones.

- `audio_decoder` cuts each decoded packet into segments of `SEGMENT_SIZE` (1024) interleaved samples; the last one of a packet is short (`valid_samples`).
- `playback_engine::track::DecoderLoop::decode_more` hands that short slice to `Resampler::process_segment`, whose doc says the input "must be exactly SEGMENT_SIZE samples". It deinterleaves only the frames given into its 512-frame buffers, and the rest keep the previous chunk's frames, which rubato's `SincFixedIn` then resamples as if they were audio.
- An MP3 packet is 1152 frames, 2304 stereo samples: 1024 + 1024 + 256. So every packet gets 384 stale frames appended (about 8.7 ms every 26 ms). The track plays about a third longer, stuttering at about 38 Hz, and the playhead drifts off the audio.
- Only resampled sources are hit: a 44.1 kHz file into the 48 kHz output. MP3s are mostly 44.1 kHz. A 44.1 kHz FLAC with 4096-frame blocks splits into whole chunks, and 48 kHz files skip the resampler, so those sound right.

Fix: the resampler keeps a partial chunk between calls and resamples only whole chunks (and flushes the tail at the end of the track), with a test that a 44.1 kHz source made of 1152-frame packets comes out at 48/44.1 of its length, without repeated frames.

## Merged (2026-12-31, c21b927f)

The fix is in develop: `audio_resampler` resamples only whole chunks, keeps the partial one between calls, and flushes the tail at the end. It drops no start delay, because rubato 0.15's `SincFixedIn` adds none (its `output_delay()` of 139 frames doesn't describe it). Tests through `DecoderLoop` with 1152-frame packets at 44.1 → 48 kHz failed before the fix (1.33× too long, the sine off by 0.848) and pass after it; the timing and tail tests fail against the broken variants. Reviewed to merge, gate green. Left: audio deployed on a node, and Joakim listening to tixotrop and strumpbyten.

## Hotfix 0.69.2 (2026-12-31)

With Joakim's OK (Ludwig 2070, 2075), the fix alone went out as hotfix 0.69.2: merged to master, tagged v0.69.2, back-merged to develop. Left: Joakim pushes master, develop and the tag; CI publishes the packages; stage2, then dudemusic, update through their Updates pages; Joakim listens to tixotrop and strumpbyten.
