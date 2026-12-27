---
status: open
roadmap: bandcamp
---

# Bandcamp check-updates job stuck "already running" after its CLI session died

Moved from GitHub #143.
Labels: bug

On stage2 (2026-11-30), a `check-updates` job started from `mdma source bandcamp` over ssh lost its client when the ssh session was killed. The job then stayed "already running" for over 7 minutes at about 0% CPU with no TCP connections, refusing new requests, until `sv restart mdma-bandcamp`. A fresh job then took about 1.4 s per item (5.5 min for 240 items).

Suspects: the job's progress is tied to the requesting client, or it hangs with no timeout or watchdog.

Repro: start check-updates from the CLI, kill the CLI within seconds, then poll GetCheckStatus and the service's CPU and TCP activity.

Done when a job runs to completion however its requester ends, or fails and clears its state; "already running" never outlives a job that does no work.
