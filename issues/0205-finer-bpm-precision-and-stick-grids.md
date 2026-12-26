---
status: done
---

# Finer BPM precision; import rekordbox grids from a USB stick's ANLZ files

Moved from GitHub #205.
Labels: enhancement

rekordbox places beats with a tempo finer than hundredths (133.3333… where the XML says 133.33). With centi-BPM, cdj-media's beats drift up to about 12 ms by the end of a 133.33 track (1-2 ms at 174.00 and 106.14; measured on cdj-media-calib, 2026-12-08). The XML carries only 2 decimals for BPM and 3 for the first beat.

Plan (Joakim, 2026-12-08):

1. Store BPM finer now, e.g. hundred-thousandths (`1333333` for 133.3333) in BpmFact and BeatGrid, with XML imports filling zeros, so no later migration. Needs a fact-format story (ADR-053: an old reader must not misread the new scale), IPC and console display, XML export rounding to 2 decimals, and the cdj-media mapping.
2. Import rekordbox data from a stick through mdma-usb: grids from PQTZ (every beat's time in ms), cues, later waveforms, matched by path, tags and audio hash.
3. Ask cdj-media for a finer tempo or exact beat times in its API (a wish issue once step 1 lands).

Related: ADR-005 (rekordbox is the master for grids), #203, #247, ADR-048.

Done: c672337a (nano-BPM grids) and 4b1eec14 (stick import of grids). The tempo-map half is deferred in ROADMAP.
