---
status: open
roadmap: playback
---

# A Stop then Play inside one poll tick can reload the track paused while it plays

Found in the review of #310 (2026-12-29). Playback's lost-track watch (`lost`, `projects/mdma-playback/src/server.rs` around 1594-1605 and 1675) is reset only when a poll tick sees Idle. If a Stop and a start of the same track land within one 200 ms tick, and the poll takes the audio lock between the start's state change and its LoadAndPlay, mdma-audio answers "nothing loaded" (`handle_stop` unloaded it), and the poll reloads the track paused at its old position. The command then loads and plays it from 0: the speaker plays while playback and the console say Paused. The next Pause or Play puts it right.

Done when playback's own Stop or Load resets the watch (for example a generation counter like `SeekEpoch`, bumped before the effects run), proved by a test that interleaves the two.
