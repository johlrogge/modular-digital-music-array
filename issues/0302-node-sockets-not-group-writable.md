---
status: open
roadmap: reliability
---

# `mdma` on the node can't reach the library as admin after an update

Found in the read-only smoke test of production after the 0.68.1 update (2026-12-28): `mdma status` as `admin` on `mdma-johlyroger.local` failed with "Permission denied" on `ipc:///run/mdma/library.sock`. The socket is `srwxr-xr-x mdma:mdma` (created by the update's restart); `admin` is in group `mdma` but the group has no write bit. `playback.sock` is 755 too, `admin.sock` 660. `sudo mdma status` works. On stage2 the same command worked after its Update all this morning, so the mode may depend on how the service was (re)started; not yet known whether 0.68.1 changed it.

Done when the node's service sockets are group-writable for `mdma` (e.g. a umask or explicit mode set where each service binds, one place), `mdma status` works as `admin` after an Update all, and a test or the packaging check pins the mode.
