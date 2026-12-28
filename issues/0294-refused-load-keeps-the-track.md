---
status: open
roadmap: reliability
---

# A load the audio source refuses should leave the audible track playing

Found with #293 (2026-12-28). mdma-audio's engine (`components/playback_engine/src/lib.rs` `load_track` → `start_fresh`) drops everything before it opens the new file, so a missing or unreadable file cuts the music before the refusal is known. #293 recovers by reloading the held track where it was, which jumps back by the length of the attempt and leaves an audible cut.

Expected: the engine opens and probes the new file first, and stops the current track only once the new one can play. #293's rollback stays for a seek or play that fails after a good load.

Done when a refused load (a missing file) leaves the current track audible without a gap, shown by a headless engine test and by the playback log on stage2.

Simplify (Joakim, 2026-12-28): load the new track before stopping the playing one, and nothing else. The engine moves every step that can fail ahead of the cut, so an error always means nothing changed; playback's reload fallback and its question to the source (from #293) go. Cost accepted: an old mdma-audio with a new playback would leave silence on a refused load, which only a hand deploy can produce (Update all ships them together).

Decided (Joakim, Ludwig 1540): no reload after a seek or play that fails after a good load — "can a failed play have anything to do with the loaded file? Chances are the previous track will also fail. Sometimes we just have to give up." The error is returned and nothing is reloaded.

Where it stands (2026-12-28): the simplified version is merged (781f365b). Done when a refused load is shown on stage2, which needs one blob renamed for a minute (Joakim's OK, docs/decisions-to-discuss.md item 13).
