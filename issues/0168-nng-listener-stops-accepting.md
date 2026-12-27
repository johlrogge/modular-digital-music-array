---
status: open
roadmap: reliability
---

# nng 1.4 listener stops accepting for good after one failed handshake

Moved from GitHub #168.
Labels: bug

The listener-side twin of #165. Any Rep0 service (playback, library, gateway, acid) can become unreachable for new clients until it restarts, when one client closes its socket mid-handshake (a killed CLI, a timed-out probe). Existing connections keep working. Reproduced in mdma-usb tests: 19 of 100 runs timed out after a probe that dialled and dropped at once.

Mechanism, from nng-sys 1.4.0-rc.0: a failed SP header exchange (`sp/transport/ipc/ipc.c:275-285`) completes the listener's pending accept with the pipe's error. If the peer is gone before the header write, that is EPIPE, mapped to NNG_ECLOSED, and `core/listener.c:398-401` then never calls accept again. New pipes pile up in `wait_pipes`; clients connect and send, then time out.

Mitigation done: mdma-usb's playback probe keeps one `ReqSlot` connection.

Options: upgrade libnng after verifying a fix (check whether we build bundled nng-sys or link a system libnng: `cargo tree -e features -i nng-sys`); carry a patch; a service-side watchdog that re-creates a stalled listener; an ADR-030 amendment. Done when new clients can always connect after a failed handshake, shown by a test.
