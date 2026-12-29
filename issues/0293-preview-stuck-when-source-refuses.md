---
status: done
roadmap: reliability
---

# A preview the audio source refuses leaves playback stuck in Previewing

Found reviewing #237 slice 1 (2026-12-27). `playback_state.rs` `preview_at` changes the state to `Previewing{item}` before its effects run, and `server.rs` `run_preview_effects` returns the source's error without rolling the state back. So when mdma-audio refuses the load (a missing file, an unreadable part), the node says it previews something it doesn't play, over a held track that's still playing, until the user presses Back. It's true for track previews today.

#237 slice 1 hides it for recordings with the CLI's `playable()` check before sending; #237 slice 2 (Play on the node from the console) plans a 409 for a refused preview, which would answer 409 and leave the node stuck. So this comes before slice 2.

Done when a refused preview leaves the state as it was (the held track still current and audible), the caller gets the source's error, and a test drives a refusing source for a track and for a recording.
