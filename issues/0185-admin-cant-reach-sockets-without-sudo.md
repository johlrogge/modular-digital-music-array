---
status: dropped
why: sudo works.
---

# Admin user can't reach MDMA sockets on the node without sudo

Moved from GitHub #185.

On stage2 (2026-12-05) the service sockets are `srwxr-xr-x mdma:mdma` (`/run/mdma/library.sock`, `/run/mdma/sources/*.sock` including `capture.sock`, `usb.sock`, `bandcamp.sock`), so `admin` can't connect, and `mdma library covers sweep` or `mdma recordings record …` on the node need sudo. Remote clients go through the gateway and aren't affected.

Options: group-writable sockets (0770) with an `mdma` group that provisioning adds admin to; or keep it and document that local use goes through sudo or the gateway on 5555.

Done when this is decided, before covers sweep and on-node recording are used on prod, and built or documented accordingly.

Closed without doing: sudo works.
