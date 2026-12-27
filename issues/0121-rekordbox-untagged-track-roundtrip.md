---
status: done
---

# Rekordbox export of a track without artist or album can't be matched on re-import

Moved from GitHub #121.
Labels: bug

Seen in the stage2 energy test on 2026-11-18: `mdma rekordbox export` wrote "Certain mood -Spacewalk" (a .wav, `sha256:a6a75771...`) with empty Artist and Album ("Unknown Artist" only as the folder name), and `mdma rekordbox import --enrich` of the same XML reported it Unmatched. So a round trip through Rekordbox loses enrichment, including rating and energy (ADR-034), for untagged tracks, probably the common case for wav.

Done when such a track matches on re-import: by the exported file location, since the export knows which file it wrote for which hash, or by a hash-to-TrackID mapping recorded at export and matched first.

Done for the stick path: 85960f61 recognises MDMA's own exports by PcmHash. The XML import gets maintenance only (ROADMAP).
