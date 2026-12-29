---
status: open
roadmap: listening
---

# Listen-along preloads the next track, so track to track has no gap

ADR-064 S3 says listen-along preloads `queue[0]` when less than 20 s are left of the current track (`docs/adr/064-listen-along-and-none-speaker.md`, around line 155). #237 slice 3 built the gapless part chain (`static/js/gaplessChain.js`) and listen-along now plays every item through it, but a track is one part of unbounded length, so moving from one track to the next is still a reload and the listener hears a gap the speakers don't.

Done when, with listen-along on, the next queued track is loaded in the chain's spare element in the last 20 s and plays on at the node's switch without a reload, shown by a chain test and by ear on stage2.

Built on `feature/listen-preload-next`: listenLogic's `nextOf` offers `queue[0]` to the chain, which loads it by its one preload rule (`PRELOAD_MS`, now 20 s for a recording's parts too) and starts it at the track's end; the node's switch to it is a `join`, with no reload. A Skip to it stops the old track at once and joins at the node's position. A queue change swaps the spare, and the node going anywhere else is the normal load.

Departure: the same track queued next (`queue[0]` equal to `now`) is not preloaded. The node then does not switch items; it starts the track over, so there is no switch to join, and that track still reloads at its start as before.
