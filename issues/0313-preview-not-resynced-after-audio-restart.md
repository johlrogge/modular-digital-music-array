---
status: open
roadmap: playback
---

# A preview or recording isn't reloaded after mdma-audio restarts

Found in the review of #310 (2026-12-29). #310 reloads a playing or paused track that the audio source lost, paused. A Previewing state returns early (`projects/mdma-playback/src/server.rs` around 1592), so a source restart during a preview leaves it stale. Play there now answers an error and goes back to paused (`resume_refused`), so it is honest, not silent, but the preview doesn't come back. Also: when a track is lost for good, playback goes idle and says why only in the log; the page sees a plain TrackStopped.

Done when a preview the source lost is reloaded (or ends with a reason the page shows), as Joakim decides, proved by a test.
