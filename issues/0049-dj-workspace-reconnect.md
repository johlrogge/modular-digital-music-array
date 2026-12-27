---
status: dropped
why: VISION says there is no DJ console; Joakim chose to remove dj-workspace instead (#284).
---

# dj-workspace: no reconnect after ConnectionFailed

Moved from GitHub #49.
Labels: enhancement

In `bases/bevy-app/src/ipc.rs`, a failed connect sends `ConnectionFailed` and the IPC worker exits. Every later send goes into a closed channel without notice, so a Pi that isn't up at launch means restarting the app.

Done when the UI offers Retry, which reruns `spawn_ipc_worker`, replaces the `IpcChannels` resource and sets `ConnectionStatus` back to `Connecting`.

Closed without doing: VISION says there is no DJ console; Joakim chose to remove dj-workspace instead (#284).
