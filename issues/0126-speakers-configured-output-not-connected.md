---
status: open
roadmap: listening
---

# Speakers: say when the configured output is not connected

Moved from GitHub #126.
Labels: enhancement

On stage2 (0.41.0) after the iFi DAC moved to prod: `GET /player/audio-output` returns the saved config from `/metadata/audio-output.json` (the iFi at 384000 Hz) although the device is absent, `GET /player/audio-outputs` correctly returns `[]`, and the Speakers page says only "No speakers found". Playback logs `no target node available`.

Done when:

1. the Speakers page shows a configured `device_name` missing from the list as "Configured: iFi ... (not connected)";
2. mdma-audio warns when ListOutputs lacks the configured device, and `list_sinks` logs pw-dump's stderr and node count, so "no sinks" differs from "no access";
3. the console (`src/main.rs`, the audio-outputs handler) returns `PlaybackFailure::Unexpected` on an unexpected reply instead of a silent `[]`, as `player_audio_output` does.

To check once a DAC is on stage2: `10-mdma-rates.conf` allows 44100/48000/88200/96000 while the config asks for 384000 (#127). Related: #257 (Settings > Speakers on utsikt).
