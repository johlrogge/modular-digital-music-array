---
status: done
---

# Library search shows retired (replaced) tracks

Moved from GitHub #101.
Labels: bug

`search_tracks` and `tracks_where` (`components/library_service/src/service.rs`) filter only on `!t.is_hidden()`, which is `deleted_at.is_some()`; `is_retired` (`Replaces`, in `components/library_projection/src/lib.rs`) isn't consulted. If a dedup merge stops halfway (the winner holds `Replaces(loser)` while the loser is still live), the loser still shows in the console, CLI search and album pages. The Interloper duplicates on stage2 were a different case (genuine different purchases, no Replaces).

The projection docs say retired losers stay live until empty. Done when it's decided whether search hides retired tracks, the decision is recorded, and search follows it.

Done: 125524b6 finishes merges that left their loser indexed, the only way to reach this.
