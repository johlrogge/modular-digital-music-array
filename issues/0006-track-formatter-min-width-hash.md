---
status: dropped
why: speculative mdma view options with no request.
---

# track_formatter: MinWidthHash<const N> for a --hash=N width hint

Moved from GitHub #6.

`mdma view` should accept `--hash=10` and the like. That needs a hash type whose minimum width is in the type: a `MinWidthHash<const N: usize>` newtype, with its own `ShortenAlgorithm` that clamps to N, or clamping after `corsett::resize_columns`. File: `components/track_formatter/src/hash_cell.rs`.

Done when `mdma view --hash=N` never shows a hash shorter than N.

Closed without doing: speculative mdma view options with no request.
