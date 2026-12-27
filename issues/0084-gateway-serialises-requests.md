---
status: done
---

# Gateway serialises all requests: one slow backend blocks every client

Moved from GitHub #84.
Labels: enhancement

The gateway forwards one request at a time; a source request has a 10 s timeout, and while it's in flight library queries, playback control and the console all wait. A slow Bandcamp call or a hung backend freezes the node for everyone.

Done when requests are handled concurrently (an async ROUTER/DEALER-style relay or a task per request instead of one blocking REQ/REP loop), with per-backend timeouts that fail only the affected request, so a slow request delays only its caller. Long operations then fit as "accepted" plus background work (#81), with server-side playlist import as the first user, and the CLI's 5 s total timeout can become an idle timeout. Confirm the current loop and NNG socket patterns in code before designing.

Done: 66ac654f (feat(gateway): serve requests concurrently with per-request nng contexts) / projects/mdma-gateway/src/main.rs
