---
status: dropped
why: no client sends deck B, and multi-deck is deferred; it comes back with a second deck.
---

# Playback ignores the deck field; deck B is never refused

Moved from GitHub #110.

ADR-017 §1.8 says playback refuses commands naming deck B until there is a second deck, but `projects/mdma-playback/src/server.rs` matches every command with `deck: _`, so a client sending deck B silently gets deck A.

Done when one check where playback dispatches a command (not one per command) refuses any deck other than A with a typed error, backed by a table test over every command variant.

Closed without doing: no client sends deck B, and multi-deck is deferred; it comes back with a second deck.
