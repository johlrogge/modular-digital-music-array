---
status: doing
roadmap: reliability
---

# A load the audio source refuses should leave the audible track playing

Found with #293 (2026-12-28). mdma-audio's engine (`components/playback_engine/src/lib.rs` `load_track` → `start_fresh`) drops everything before it opens the new file, so a missing or unreadable file cuts the music before the refusal is known. #293 recovers by reloading the held track where it was, which jumps back by the length of the attempt and leaves an audible cut.

Expected: the engine opens and probes the new file first, and stops the current track only once the new one can play. #293's rollback stays for a seek or play that fails after a good load.

Done when a refused load (a missing file) leaves the current track audible without a gap, shown by a headless engine test and by the playback log on stage2.
