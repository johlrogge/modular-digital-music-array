---
status: dropped
why: duplicate of #165, which lists the Sub0 subscribers and gateway bridges.
---

# Event subscribers silently go deaf when nng's dialer dies

Moved from GitHub #112.

With the bundled nng 1.4.0-rc, a reconnect ending in `NNG_ECLOSED` stops the dialer for good. The Sub0 event paths dial once and loop on `recv`, and a dead dialer gives no recv error, so live updates stop silently until a restart. Affected: the gateway's `spawn_event_bridge` (`projects/mdma-gateway/src/main.rs`), the TUI and client subscribers (ADR-030 §4.1, §4.5), and `Node::event_address` consumers. The rule from the ADR-030 amendment: never trust nng's dialer to recover; on a connection-class failure, replace the socket.

Done when something notices (pipe notifications through `Socket::pipe_notify`, or source heartbeats with a recv timeout), one shared rebuild step makes a fresh Sub0, subscribes and dials again with a short backoff for both gateway bridges and client subscribers, and a test with a stoppable fake Pub0 and a `cfg(test)` hook that closes the dialer shows updates resume.

Closed without doing: duplicate of #165, which lists the Sub0 subscribers and gateway bridges.
