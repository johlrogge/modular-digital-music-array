---
status: dropped
why: not seen again in later flashes; feature/beacon-profiles makes each INSTALL create its log dir.
---

# /var/log/<svc> missing on a fresh image: INSTALL post hook may not run in the chroot

Moved from GitHub #21.

On a freshly flashed beacon SD card, `/var/log/beacon` did not exist on first boot, so svlogd restart-looped and beacon's output was lost (the web UI's SSE log stream showed nothing). The symlink `/var/service/beacon` was there, but it may have come from void-mklive's `mdma-hook.sh` rather than the package's INSTALL script. The generator emits the mkdir at `scripts/package/create-service-package.sh:170`.

Hypotheses: xbps-install in the void-mklive chroot skips INSTALL post hooks; the mkdir failed silently; or something undid it later. Workaround: `mkdir -p /var/log/beacon` after first boot.

Next step: on a fresh flash, check whether all 8 services lack their log directory or only some. Done when every service's log directory exists on first boot of a fresh image.

Closed without doing: not seen again in later flashes; feature/beacon-profiles makes each INSTALL create its log dir.
