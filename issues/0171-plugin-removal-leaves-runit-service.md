---
status: open
roadmap: updates
---

# Packaging: removing a plugin leaves a dangling runit service

Moved from GitHub #171.
Labels: bug

In the 0.49.0 rehearsal on stage2 (2026-12-03), `xbps-remove mdma-usb` removed `/etc/sv/mdma-usb/run` but left the `/var/service/mdma-usb` link, `/etc/sv/mdma-usb/{supervise,log}` with `runsv` and `svlogd` still running, and `/run/mdma/sources/usb.sock`; the package has no REMOVE script. Reinstalling through `POST /api/plugins/mdma-usb/install` succeeded, but the service stayed down: INSTALL saw the existing link and neither linked nor started it. The console has no uninstall action for plugins. A fresh install isn't affected.

Done when a REMOVE script stops the service, unlinks `/var/service/<pkg>` and removes its socket (data left alone), a reinstall brings the service up whatever was left behind, and this holds for every mdma-* template with a runit service (check the shared INSTALL pattern). Optionally the console offers uninstall.
