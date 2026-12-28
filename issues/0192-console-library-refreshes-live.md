---
status: open
needs: [285]
roadmap: listening
---

# Console: library view refreshes by itself as tracks arrive

Moved from GitHub #192.

At the first beta tester's (2026-12-05), Bandcamp sync ingested 25 tracks within minutes, but the console library looked empty until the page was reloaded.

Done when the library view updates live as tracks are ingested (Bandcamp, inbox, uploads) or changed, without a reload, through ACID's Facts events on the page's event stream (main.rs `relay_json`, core.js), and bursts are coalesced (a 6-track release redraws once). #285 (the console never hears Facts events) delivers both: the console hears ACID's events on the gateway's publisher, and the page reloads the catalogue 2 s after the last one.

Keeping scroll position, filters and selection across that reload, and a "Syncing from Bandcamp: N new" indicator, are #296 (a live reload keeps the reader's place, and a sync shows its progress).
