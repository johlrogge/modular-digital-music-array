---
status: done
roadmap: playback
---

# Playback stays "playing" after mdma-audio restarts, and Play fails silently

Found on stage2 (2026-12-29) after `deploy-audio`. A freshly started mdma-audio has nothing loaded, so it opens no output (`/api/player` says `"output":"absent"`, `position_ms` null). mdma-playback kept running with its own state (a track, playing or paused) and never loaded the track into audio again. Every Play then answered `Error "nothing loaded"` from audio, which playback logged as a warning and answered Ok to the console. Joakim saw a connected Fosi Q6 reported as absent, and playback that would not start, even muted. Restarting mdma-playback (or loading a track again) brought it back.

It happens in the field too: each package's INSTALL restarts only its own service (`void-packages/srcpkgs/mdma-audio/INSTALL`, `mdma-playback/INSTALL`; the console's updater never restarts one, `projects/mdma-console/src/packages.rs:346-354`), so an update that restarts audio after playback, or a runit restart of a crashed audio, leaves playback stale.

Two faults:
- The poll treats `Ok(None)` (nothing loaded) like "no info" (`projects/mdma-playback/src/server.rs:1596-1614`): playback should see that the source lost its track while it believes one is loaded, and recover (reload the track at its position, or go idle and say so).
- Resume answers Ok when audio refused (`projects/mdma-playback/src/server.rs:524-530`, through `execute_effects`): an error reported as success.

Done when restarting mdma-audio under a playing or paused playback leads to a track that plays again (or an honest idle), proved by a test with the source restarted under playback, and on stage2 with `sv restart mdma-audio`; and a refused Play reaches the console as an error.

Joakim (1778): in v0.69.0; when audio has lost the track, playback reloads it at its position, paused.

Done (develop de56d0fe, stage2 2026-12-29): with a track playing at 12.9 s, `sv restart mdma-audio` left it paused at 13.8 s two seconds later ("The audio source lost … loading it again at 13815ms, paused"), and Resume played on. With mdma-audio stopped, Resume on the paused track answered 409 with playback's words. Follow-ups: #312 (a Stop then Play inside one poll tick), #313 (previews aren't reloaded).
