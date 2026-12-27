---
status: open
roadmap: onboarding
---

# Beacon self-update kills its own xbps transaction, leaving the package unpacked

Moved from GitHub #76.
Labels: bug

On stage (2026-11-02), "Update Beacon Now" took the beacon from 0.29.0 to 0.30.0 and the new binary runs, but `xbps-query -l` shows `uu beacon-0.30.0_1`; it was `uu` at 0.28.0 too, so every self-update does it. `update.rs` runs `xbps-install -uy beacon` as its child, and the INSTALL `post` runs `sv restart beacon`, which kills the beacon's process tree with the transaction in it. xbps never records the install, later post steps are skipped, and the page never gets a final message (#67). `xbps-reconfigure beacon` repairs it.

Done when the beacon doesn't restart itself from inside its own transaction: for example update.rs sets `MDMA_BEACON_SELF_UPDATE=1` so INSTALL skips the restart, then reports the outcome and restarts itself (`setsid sv restart beacon`, or exit and let runit restart it); or the transaction runs detached in its own process group. Verified when `xbps-query beacon` says `installed` after a self-update and the page shows a final status.
