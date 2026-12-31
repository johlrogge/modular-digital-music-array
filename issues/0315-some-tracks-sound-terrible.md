---
status: doing
roadmap: listening
---

# Some tracks sound terrible when played

Joakim (2048, 2026-12-31): "Some files, probably mp3s sound terrible. Examples: tixotrop and strumpbyten". Asked in 2063 which Pi, what it sounds like and where he heard it. My session can't reach a Pi until it starts again on the network, so the first pass is the code: the MP3 decode path in `playback_engine` (Symphonia) and how samples reach PipeWire.

Done when the cause is found on the tracks named and fixed, proved by a test that fails on it before the fix, and the tracks sound right on the node.
