---
status: open
roadmap: rekordbox
---

# Stick import: let the user pick a candidate for ambiguous tracks

Moved from GitHub #234.
Labels: enhancement

A stick import leaves `# missing: … (ambiguous; rekordbox stick X) {hashA|hashB}` when the ADR-047 ladder finds several library tracks. Not guessing is right, but the user can't act on the line except by dedup and a full re-import, or editing by hand. On stage2 (2026-12-18), 3 entries across march-Trance-set, march-hypno and ellinor: Joves – Silver Nymph (and its Original Dub), Carbon Based Lifeforms – Rymden3000 (two copies, one without album), and E. Artemiev, Van Morph – Crusade (an AIFF with BPM and key, a FLAC without).

Done when:

- the rekordbox stick page of the mdma-usb console extension lists ambiguous tracks with their candidates (title, album, format, duration, BPM, key, preview);
- picking one resolves the playlist line in place and applies the stick's facts (BPM, key, grid, cues) as for a Definitive match;
- the choice is a fact, so re-importing the same stick resolves the same way;
- optionally, "these are duplicates" hands the candidates to the console's duplicates flow.

Never pick automatically among duplicates; the user decides. Related: ADR-047, ADR-057, the console dedup work (D1-D4).
