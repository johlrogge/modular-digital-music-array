---
status: open
roadmap: rekordbox
---

# Two stick tracks with the same title are not identified

Found on JOHLYROGER (2026-12-28, read-only `mdma rekordbox import --grids-only --dry-run --report`): the stick has two "Omiki, Kevin de Vries - Gloria  (Extended Mix)" entries, tracks 420 and 572. They point to different AIFF files (58 MB from Feb 7, 85.5 MB from May 4) and have the same duration. Both come out NotIdentified, so neither gets a grid row, although MDMA's library has both (c86812e15ac8 and 36ccc2a883ef, the same PcmHash). Track 420 carries the cues; 572 has none.

Done when each stick track is matched to its own library track, by its file where the metadata ties, and the report says which file matched which hash. Joakim asked for this issue in Ludwig 1696.
