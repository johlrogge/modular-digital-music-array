---
status: done
---

# Selecting a speaker sets its max rate (768 kHz), so playback is noise

Moved from GitHub #134.
Labels: bug

On prod (0.42.0), selecting a Fosi Q6 stored `sample_rate: 768000`, its maximum, in `/metadata/audio-output.json`. mdma-audio labelled its PipeWire stream F32LE 768 kHz while decoding at 44.1 kHz ("Source rate matches target (44100Hz), no resampling needed"), and the graph ran at 48 kHz: the samples played about 17 times too fast, as noise. It also logged `pw quantum larger than scratch buffer; growing (allocates in RT callback)`.

Done when:

- selecting a speaker never defaults to the device's maximum rate; listening is bit-perfect at the track's rate where the device and graph allow it (#127);
- the stream's labelled rate always equals the rate of the samples produced, and the "matches target" check compares the right values;
- a persisted `audio-output.json` with an unrunnable rate is corrected or ignored on load;
- the RT callback never allocates (scratch buffer sized for the worst case up front).

Workaround: set the speaker's rate to 44100 or 48000.

Done: aee662c9 (fix(audio): plan stream rate per track and sink, set node.rate) / components/playback_engine/src/audio_config.rs
