---
status: done
---

# rekordbox import: non-ASCII paths in Location decoded as Latin-1

Moved from GitHub #53.
Labels: bug

Percent-decoded `Location` bytes are read as Latin-1, so `Tiësto` becomes `TiÃ«sto` and `Yør` becomes `YÃ¸r`. `rekordbox_roundtrip` uses `Location` as the authoritative key to the `ContentHash`, so every track with a non-ASCII path (the library has artists like `Grigoré`) misses that lookup and falls to the artist/title matcher, or doesn't match at all.

Done when the percent-decoding in `components/rekordbox_xml` decodes the bytes as UTF-8, with a deliberate choice for invalid sequences (lossy or error, not a byte-to-char cast), a round-trip test with `Tiësto`, `Yør` and `Grigoré` showing write then parse is identity, and the writer checked for the same asymmetry.

Done: 58c4a18d (percent_decode decodes bytes as UTF-8).
