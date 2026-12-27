---
status: dropped
why: harmless by its own text or has a workaround; untouched.
---

# Converted tracks keep a stale staging FilePath fact

Moved from GitHub #148.
Labels: bug

`sha256:694c538d…` (Jon.K, "Pas De Garçon") is a Beatport AIFF converted to verified FLAC on ingest (ADR-037, `EncodedFrom: sha256:8afd9db2…`). Its `FilePath` fact still points at `/music/staging/8afd9db2…flac`, which no longer exists. Playback works through the blob store, and integrity is fine (PcmHash matches, `flac -t` passes).

Done when, after a verified conversion, `FilePath` is the final blob location or absent, never a staging path; other converted tracks are checked for the same fact; and it is decided whether existing tracks need a corrective fact. Start from where the converted-ingest code of ADR-037 asserts `FilePath`.

Closed without doing: harmless by its own text or has a workaround; untouched.
