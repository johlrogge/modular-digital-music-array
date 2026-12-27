---
status: open
roadmap: rekordbox
---

# Stick import: make choices first, identify by metadata, hash only what's needed

Moved from GitHub #249.
Labels: enhancement

Joakim (2026-12-21): "It seems we should be able to make the choices earlier. Hashing is not necessary if we don't import audio right?" Today a normal stick import hashes every audio file first, even with audio unchecked: hours for JOHLYROGER's 873 files and 76 GB (#246). `--grids-only` (ADR-069 S3) identifies by the ADR-047 metadata ladder at Definitive from the pdb and ANLZ in seconds (782 of 874 matched), but is a separate `Mode` that needs a capability guard before the console can offer it.

Wish: choices first, with the plan derived from the selection; identify by metadata first and hash only tracks left unidentified or ambiguous, and audio actually imported; retire the grids-only mode; optionally the hash cache of #246. Keep the evidence gate (a metadata-only match for a track without a grid needs an ADR-066-probable file), the no-churn guarantees, user grids untouched, and dry-run reports.

Architect's plan (2026-12-21), "evidence admits, kinds select" (ADR-070): one pure identify function shared by plan, dry run and job, returning `Settled(entity, Join)` or `NeedsRead`, with `Join` one of File, ReadAndNamed, Probable or Corroborated; nothing written without a Join; a new `Selection.reading` (Unsettled by default, Everything, Nothing; Nothing with audio is refused); `Mode::GridsOnly` becomes a preset; grid rows in every stick report; `MissingReason::NotIdentified` for playlist entries. Slices: S1 the CLI dry run reads nothing; S2 Join, Reading and the GridsOnly retirement on the CLI; S3 node and console; S4 cache hardening.

Open questions for Joakim: does Corroborated admit all kinds; does Grids only also write BPM and key; does Reading default to Unsettled; should artist-and-title-only SameTrack stop (a separate issue). Done when S1-S4 are built.
