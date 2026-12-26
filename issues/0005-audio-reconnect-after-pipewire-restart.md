---
status: done
---

# audio: mdma-audio does not reconnect to PipeWire after a PipeWire restart

Moved from GitHub #5.
Labels: bug

After PipeWire restarts (seen on mdma-909.local on 2026-04-19, after deploying `10-mdma-rates.conf`, whose post-install restarts it), mdma-audio keeps running with a dead stream. A new track plays about 5 seconds from the ring buffer, then goes silent while the state still says `Playing` with a frozen position. `sudo sv restart mdma-audio` recovers.

Done when mdma-audio notices the disconnect (an error or state callback on the context or stream in `components/audio_output/src/pipewire_output.rs`; the lifecycle is in `components/playback_engine/src/lib.rs`) and reconnects, at the latest on the next `load_track`, and never reports `Playing` while no audio flows.

Done: 9290f146 (heartbeat health; a stalled output is re-created on the next load) and 01369b3e.
