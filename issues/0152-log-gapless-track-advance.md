---
status: dropped
why: diagnostics for a click hunt that isn't open; they come back with the next audible fault.
---

# Gapless track advance isn't logged in mdma-audio

Moved from GitHub #152.
Labels: enhancement

Diagnosing clicks on the Fosi Q6 on stage2 (2026-11-30), `/var/log/mdma-audio/current` couldn't tell which track played when: Load, Play, Preload, Stop and SetOutput are logged, but the gapless advance to the preloaded track is not.

Done when the engine logs one INFO line when it promotes the preloaded track, with the old and new track hashes, the stream rate and conversion (BitPerfect, Resampled or Unchecked, ADR-041), and the heard position of the old track at the cut. mdma-playback may log the advance it observes too. Companion of #153.

Closed without doing: diagnostics for a click hunt that isn't open; they come back with the next audible fault.
