---
status: open
roadmap: rekordbox
---

# rekordbox import: substring artist/title lookup can match the wrong track

Moved from GitHub #51.
Labels: bug

`RekordboxLookup::find_by_artist_title` in `projects/mdma-cli/src/main.rs` queries with `StringQuery::Contains` for artist and title, but `track_matcher` assumes exact matches (its `normalize()` only lowercases, trims and collapses whitespace), and its `MockLookup` tests can't see the CLI's looseness. On a real 601-track import this gave false `Ambiguous` results ("Near" vs "Near (Dub Mix)", "Silver Nymph" vs "Silver Nymph (Original Dub)"). The dangerous case is a single superstring hit: it reads as `Definitive` and `--enrich` writes BPM, Key, BeatGrid and MemoryCue onto the wrong track. The ±2 s duration check doesn't help (6:59 vs 6:57).

Done when the lookup is exact on the normalised form (see #31, StringQuery::Equals), a `track_matcher` test with superstring titles locks that "Near" doesn't match "Near (Dub Mix)", and the `TrackLookup` docs state the exactness. A fuzzy tier, if wanted, is an explicit lower-confidence phase in `track_matcher`.
