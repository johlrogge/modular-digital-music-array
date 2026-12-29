---
status: open
needs: [293]
roadmap: recordings
---

# Recordings play on the node as a held listen (ADR-065 B1-B3, ADR-064 S5)

Moved from GitHub #237.
Labels: enhancement

Beta feedback: playing a recording still plays in the browser; it should play through the node (the mixer) unless you listen along. Decided in ADR-065 (accepted) and ADR-064 S5, not built. Slices:

- B1: `PlayRef`, the playback state machine, gateway passthrough;
- B2: mdma-audio part plan (gapless and seek across parts, Finished after the last part);
- B3: console Play on the node; the bar shows "Playing recording · Back to X";
- S5: the recordings button becomes the node's Play; listening on the device goes through listen-along;
- B4: CLI and TUI.

Done when: given a saved recording, pressing Play sounds from the node's speakers, the bar says "Playing recording", and when it ends the track I was on comes back. Deploys playback, audio and gateway, which stops the music.

Where it stands (2026-12-28): all four slices are merged and on stage2. Waiting only for Joakim's hand check: Play on a recording on stage2 with the sound up, the bar says "Playing recording · Back to X", and the track comes back at its end.
