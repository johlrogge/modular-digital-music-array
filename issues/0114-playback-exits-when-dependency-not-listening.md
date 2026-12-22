---
status: done
---

# mdma-playback exits on startup when a dependency socket isn't listening yet

Moved from GitHub #114.
Labels: bug

On prod, mdma-playback exited on its first start at both the 0.39.0 and 0.39.1 upgrades (2026-11-18) with `NNG error: Connection refused` (`projects/mdma-playback/src/main.rs:61`, then `:71`); runit restarted it about a second later and it worked. Nothing stays down, but the log shows a misleading error. It looks like a synchronous `dial` to the audio or acid socket; the library client already uses `connect_with_timeout`, which redials in the background (8a596f6).

Done when those clients connect with `connect_with_timeout` or an equivalent, so a late dependency is retried and the process doesn't exit. Related: #78 (bare "Error:" after boot).

Done: 3d0f36a2 (fix(playback): survive audio source restarts at startup and after) / projects/mdma-playback/src/main.rs
