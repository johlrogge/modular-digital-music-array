---
status: open
roadmap: reliability
---

# Long-lived Req0 clients still exposed to dead dialers (ADR-030 #111)

Moved from GitHub #165.
Labels: bug

After an IPC listener restart, NNG's dialer can die with `ECLOSED` and never redial (nng-sys `core/dialer.c:408-411`). ADR-030's #111 amendment requires long-lived clients to replace the socket after a connection-class failure. #158 extracted `nng_transport::ReqSlot`, used by the gateway and playback to audio. Not covered yet:

- playback to library during the startup queue restore (`SharedSocket::connect_with_timeout`, retrying for about a minute; a library restart in that window kills every retry);
- mdma-usb to admin (`projects/mdma-usb/src/hardware.rs:57-58`, nothing acts on `take_unreachable`);
- `IpcLibrary` in `projects/mdma-usb/src/import/library.rs:47`, one `SharedSocket` for the process's life;
- Sub0 subscribers (TUI events, the gateway's Sub0 bridges).

Done when each moves to `ReqSlot` (or an equivalent re-subscribe slot for Sub0), each tested with nng_transport's dead-dialer hook.

Related, outside this: a restarted mdma-audio has nothing loaded while playback's state says loaded; check how the poll loop handles `Ok(None)` while playing. Listener-side twin: #168 (added in the move).
