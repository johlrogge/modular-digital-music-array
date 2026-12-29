---
status: done
roadmap: grid-editor
---

# Exports name bar 1 by rule A, so a re-import keeps it

Found building the #250 phrase anchor fix (2026-12-29, ADR-059 §7 as amended). The readers now take rekordbox's bar 1 as the bar its first listed beat sits in (rule A). The exports still name only the first bar start at or after 0 ms (ADR-059 §8): the XML writes it with `Battito` 1, and the stick lists the beats back to 0 ms with their places. Read back by rule A, the XML gives bar 1 at that first bar start, and the stick at the bar of its first listed beat. The two differ when bar 1 starts before 0 ms (Gloria, fixed: −0.54 ms), and both differ from the shown grid when its beat 1 is a later bar (a `p` in MDMA).

So a re-import of MDMA's own export re-reads bar 1 once (`BarOne`) over a rekordbox grid that is shown, and rekordbox, given MDMA's XML, counts its bars from the later bar start. A user grid is not touched.

Done when the XML writes `Inizio` at the first beat in the track with the `Battito` of its place in the shown grid's bars (as rekordbox's own XML does), the stick export lists its beats the same way, and a test shows that an export of a grid whose bar 1 is the bar touching 0 ms reads back with the same `beat_one` from either format.

Done in feature/phrase-anchor (2026-12-29): `tempo_from_grid` writes the first listed beat and its place; the import compares an incoming grid where it is anchored. The stick export already lists its beats back to 0 ms with their places; its read-back of a grid whose first downbeat is a fraction of a ms off whole ms is #308.
