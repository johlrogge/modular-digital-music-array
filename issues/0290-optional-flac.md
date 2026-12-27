---
status: doing
roadmap: library
---

# Storing lossless uploads as FLAC should be the user's choice

A beta tester uploads a batch of AIFFs and waits about a minute per track (Joakim, Ludwig 1476): "the tracks are there, I have space, I did not ask for conversion". The architect's note (`docs/design/290-optional-flac.md`): in a batch of 100, a track isn't listed or playable until every conversion ahead of it is done (5–8 s each on stage2, #289), and the waveforms wait for the whole queue. Nothing in the library needs the FLAC: identity, tags, waveform, playback and export all work on a stored AIFF, which is already today's path for refused files.

Proposed: a node setting, "store lossless files as uploaded / compressed to FLAC", on Settings > Add music; later, the console shows what compressing would save once the disk fills past a threshold, and compressing becomes a user action (ADR-051). A new ADR-074 amends ADR-037 decision 1.

Done when, with the setting on "as uploaded", a batch of 5 AIFFs on stage2 is listed within about a second each, with no encode in the phase log; and "compressed" behaves as today.

Joakim decided (Ludwig 1479): build slice 1 (the switch) with the recommended defaults: "as uploaded" for new and existing nodes, existing FLACs stay, no per-run flag on `mdma upload`; the saving note (threshold 80 %) and the Compress button later. `dedup --deep` does not compress: "deduping is not the same as recompressing"; when duplicates differ in format, the FLAC copy may be preselected as the one to keep.
