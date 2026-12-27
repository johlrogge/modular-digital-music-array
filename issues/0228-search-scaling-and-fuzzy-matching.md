---
status: dropped
why: not planned or not urgent by its own text; the decided text stays in this file.
---

# Search: measure scaling at 10k and 100k tracks; consider automata for fuzzy matching

Moved from GitHub #228.
Labels: enhancement

A beta tester found console search "impressively fast, much faster than iTunes" (2026-12-16). It runs in memory on the node (`library_projection::search`, shared with the CLI's replica search, ADR-030); prod has about 900 tracks and the Pi 5 16 GB RAM. Joakim asks how far it scales and whether matching can get smarter.

1. Measure with a deterministic benchmark (not a CI timing test): generated libraries of 1k, 10k and 100k tracks with realistic fields; query latency and memory per track for one word, prefix while typing, and several words; whether it scans or indexes, and where latency grows.
2. Compare typo-tolerant and prefix matching through e.g. an FST and Levenshtein automaton (the `fst` crate's approach) with today's, on quality (typos, diacritics like "Ängarna", "&" versus "and") and cost (build time, memory, update cost).

Search and ranking stay in `library_projection`. Not urgent. Done when the measurements and the comparison are reported.

Closed without doing: not planned or not urgent by its own text; the decided text stays in this file.
