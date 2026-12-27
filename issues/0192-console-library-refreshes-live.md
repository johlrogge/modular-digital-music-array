---
status: open
roadmap: listening
---

# Console: library view refreshes by itself as tracks arrive

Moved from GitHub #192.

At the first beta tester's (2026-12-05), Bandcamp sync ingested 25 tracks within minutes, but the console library looked empty until the page was reloaded.

Done when the library view updates live as tracks are ingested (Bandcamp, inbox, uploads) or changed, without a reload: through a library-change signal comparable to the playback SSE relay (main.rs `relay_json`, core.js), e.g. an ACID or library facts event, or a cheap polled "library version". Bursts are coalesced (a 6-track release redraws once), and scroll position, filters and selection are kept. Consider a small "Syncing from Bandcamp: N new" indicator during a sync.
