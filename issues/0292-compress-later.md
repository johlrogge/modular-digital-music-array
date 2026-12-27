---
status: open
roadmap: library
---

# Show what compressing would save, and let the user compress later

Slices 2 and 3 of `docs/design/290-optional-flac.md`, which Joakim left for later (Ludwig 1479). With #290, lossless uploads are stored as uploaded by default (ADR-074).
- **Slice 2:** once disk use passes 80 %, Settings › Add music shows "N tracks stored uncompressed; compressing would free about X–Y GB", folded in `library_projection` from `Format` and `FileSizeBytes`. Read-only.
- **Slice 3:** a "Compress" button that runs ADR-051's reconvert (Proposed, not built).

Done when, on a node past the threshold, the console shows the saving, and compressing frees the space while every track keeps playing.
