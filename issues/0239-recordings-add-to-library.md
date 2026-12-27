---
status: open
roadmap: recordings
---

# Recordings: "Add to library" makes a recording an ordinary track

Moved from GitHub #239.
Labels: enhancement

Beta feedback: recordings should be playable from the library like any song, as an active choice per recording.

Decided by Joakim: the library copy is the mastered render (the export's peak normalize), and it is a copy; the recording stays in Recordings, marked "In library". The node renders one master with the existing export render (recording_render, tags, cover) and ingests it as an owned track with its own content hash. The recordings layer may state "promoted to <hash>" (ADR-038 lets ephemeral layers name owned hashes); the owned layer never names the recording. Needs a short ADR-039 §10 or ADR-065 amendment; the architect picks the ingest path mdma-usb reuses.

Done when: given a recording, pressing "Add to library" makes it show up in the library, queueable, searchable and writing plays like any track, and the recording stays in Recordings marked "In library".
