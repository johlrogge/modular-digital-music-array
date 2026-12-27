---
status: dropped
why: speculative mdma view options with no request.
---

# track_formatter: RemovableHash for an opt-in column drop in mdma view

Moved from GitHub #7.

When the user explicitly opts out of the hash column in `mdma view`, use a hash type whose `RemovalPolicy` is `BelowScore(...)` rather than `Never`. The hash carries the uniqueness invariant, so it may be removed only on request. File: `components/track_formatter/src/hash_cell.rs`.

Done when the opt-out lets the hash column drop under width pressure and every other path still keeps it.

Closed without doing: speculative mdma view options with no request.
