---
status: done
---

# Track identity tiers: audio hash and acoustic fingerprint with certainty-based matching

Moved from GitHub #55.
Labels: enhancement

`ContentHash` (SHA-256 of the file bytes) only answers "same file". Most of 17 ambiguous matches in a 601-track rekordbox import were the same audio with different metadata, such as Bandcamp re-downloads with embedded art.

Tier plan, agreed 2026-11-03:

- Tier 1, AudioHash v1 (`audio-sha256-v1`, ADR-010): identical encoded audio, tags ignored, exact. The component shipped in 0.35.0 but is not yet wired into ingest.
- Tier 1b, lossless PCM hash, next: the same decoded samples across FLAC, WAV, AIFF and ALAC at any compression level. Exact, because lossless decoding is bit-exact by spec.
- Tier 2, acoustic fingerprint (chromaprint-style, for example `rusty-chromaprint`), later: re-encodes and lossy vs lossless. Probabilistic, so merges are confirmed by the user.

Not doing: PCM hashing of lossy formats; their decoders are only accurate within tolerances, so tier 1 is their identity. Matching composes the tiers by certainty: equal hashes are automatic (and logged), a grey-zone fingerprint goes to review (#54), and duration is only a negative pre-filter.

Notes: the PCM hasher must respect `valid_samples` (the last `AudioSegment` is zero-padded), trim leading and trailing digital zeros, and fix sample order, interleaving and format. New `MusicValue` variants follow the usual pattern. Compute at ingest and on demand, with a backfill pass. Idea: once AIFF is ingestible, re-encode it to FLAC at ingest; tier 1b keeps its identity. Whether two releases of the same audio should merge is out of scope.

Unblocks: #54 (ambiguous report), #52 (stale facts on replaced files), and importing Rekordbox-only tracks.

Done: tiers 1 and 1b plus dedup (85960f61, bbe9d00a, d17fb237). Tier 2 fingerprinting is deferred in ROADMAP's What to Defer.
