---
status: open
---

# Volume and seek in split-architecture mode

Moved from GitHub #60.
Labels: enhancement

mdma-playback refuses `SetVolume` and `Seek` with "This command is not supported in split-architecture mode" (`projects/mdma-playback/src/server.rs`), and the CLI has no such commands. The engine is ready since the gapless work: `PlaybackEngine::set_volume` sets a linear gain ramped per buffer (heard within about a quantum), and `PlaybackEngine::seek` reopens the file at the position, leaves the track stopped and drops the preload, so the caller plays again and re-sends the preload.

Done when `stream_source_protocol` has `SetVolume` and `Seek`, mdma-audio handles them, mdma-playback routes them and re-sends the preload after a seek, and `mdma playback volume <dB>` and `mdma playback seek <time>` work. Volume in the console is optional.
