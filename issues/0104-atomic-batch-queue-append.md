---
status: done
---

# Atomic batch QueueAppend for queueing several tracks

Moved from GitHub #104.

`media_protocol::Command` has `QueueAppend { hash }` and `QueueNext { hash }` for one track, so the console's playlist queue handler (`library_playlist_queue_handler`) and CLI `queue add` (`projects/mdma-cli/src/queue.rs`) send one command per hash. A failure partway leaves the first tracks queued, and a retry queues them twice.

Done when there is an all-or-nothing batch append and batch next (`QueueAppend { entries: Vec<_> }` or a new `QueueAppendAll`), behaving like `QueueReplace` (`queue_replace_is_all_or_nothing`), across media_protocol, mdma-playback, the BDD playback simulator, media_client, mdma_client, the CLI, the TUI and the console. QueueList plus QueueReplace is not an option: that's the racy client-side CAS ADR-027 rejects. The console redesign's "Replace queue" and "Queue next/last" actions need it.

Done: bfa68d1a (fix(queue): queue a set as one atomic QueueInsert) / components/media_protocol/src/protocol.rs
