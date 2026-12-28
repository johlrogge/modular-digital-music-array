---
status: doing
roadmap: listening
---

# Console: no Facts event reaches the page on a node

Found by the library measurement (#274 S3) on stage2, 2026-12-26: a mark brought no catalogue reload, because no Facts event came.

The console's event bridge (main.rs `spawn_event_bridge`) dials `--event-socket ipc:///run/mdma/events.sock` (void-packages mdma-console `run`). That is playback's own publisher. ACID publishes on `acid-events.sock`, and only the gateway relays it, on its publisher at `tcp://0.0.0.0:5556`. So `/player/events` carries playback events but never `FactsAsserted`/`FactsRetracted`, and core.js `handleServerEvent`'s `loadCatalogueSoon` never runs on a node. Seen on stage2: the three processes' command lines are as above.

What it costs: the library never refreshes by itself when another client or a sync writes facts (#192, library refreshes live). Marks made in this page are still shown, because the POST /api/marks answer is applied in place.

Done when the console hears ACID's events on a node (for example by dialling the gateway's event publisher, or by subscribing to `acid-events.sock` too), with a test on the wiring and not only on `relay_json`. A Facts event then makes the page reload the catalogue 2 s later. The library measurement already waits for that reload when an event comes (libraryProbe.ts `settle`).
