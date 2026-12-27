---
status: dropped
why: defence in depth behind #157.
---

# mdma-admin: per-service ACL on the admin socket (SO_PEERCRED)

Moved from GitHub #199.

From the ADR-048 review (2026-12-07). The admin socket's only access control is `0660 root:mdma` (`projects/mdma-admin/src/service.rs`), so every service in group `mdma` can send every `AdminRequest`, including removable-media requests (`Mount`, `MountForImport`, `WriteMarker`, `Unmount`, `ListRemovable`) and `Reboot`. The gateway is being fixed separately to refuse removable-media requests from the network.

Defence in depth: read SO_PEERCRED on each connection; allow removable-media requests only from mdma-usb's user or unit, and Reboot and ServiceMode only from the console and gateway. This also closes a path where an `mdma` process plants `/run/mdma/sources/x.sock` as a symlink to `admin.sock` and the gateway's raw relay carries network requests to admin.

Needs per-service uids or a reliable unit identity; check the void-packages users first. Done when admin refuses requests from peers not allowed them, with tests.

Closed without doing: defence in depth behind #157.
