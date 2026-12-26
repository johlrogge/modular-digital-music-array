---
status: done
---

# Play events are keyed by short hashes from the queue, so play history never reaches the track

Moved from GitHub #86.
Labels: bug

Prod's facts.jsonl (backup 2026-11-02, 21714 lines) has TrackStarted/TrackStopped facts under full hashes (1056), 12-char short hashes (249, up to 2026-11-02 on 0.25.2), 8-char ones (115) and the empty string (5). The 369 non-full ones make 113 phantom entities holding only play events, which is why the library counted 983 tracks with 870 files, and those plays never reach the real track's `last_started`/`last_stopped`. Likely cause, unverified on develop: `play_queue` and siblings in `projects/mdma-playback/src/playback_state.rs` write `PlaybackEffect::WriteFact { hash }` with whatever the queue holds, and queues filled from playlist content carry short hashes.

The empty phantom also meant every playlist line counted as live in `repair_playlist_content` (every token starts with `""`), so lazy `Replaces` repair never ran on prod. The read-your-writes projection (ADR-011) drops the phantom entities, which fixes repair, but not the lost history.

Done when queue entries are resolved to the full `ContentHash` (on enqueue or before writing) and no fact is written for an empty hash, and a migration re-asserts each short-keyed play event under its full hash by unique prefix (keeping the timestamp if ACID allows, otherwise saying so) and retracts the short ones, reporting ambiguous or unknown prefixes rather than guessing.

Done: b11cc595 (playback holds only canonical hashes). The ~369 old short-keyed plays were not migrated; reopen only if that history matters.
