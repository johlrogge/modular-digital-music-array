---
status: open
roadmap: library
---

# One library-owned cover store for every layer (tracks and recordings)

Moved from GitHub #173.
Labels: enhancement

Decided with Joakim on 2026-12-03, for after 0.50.0. There are two cover stores: library tracks get covers extracted at ingest into `/music/cover-art/<hash>.jpg` with an untyped `CoverArtPath(String)` fact, repaired and pruned by library_service; recordings (E4) upload through `PUT /api/recordings/covers` into `/music/recordings/covers/<sha256>.<ext>` with a typed hash in `recordings.cover`, and nothing repairs or collects them. Recordings got their own directory only because the library's repair treats unknown files in `cover-art/` as orphans.

Goal, "services own facts, the library owns lifecycle". Done when:

- one cover store, owned by the library, takes image bytes from any service and returns a typed hash for its own fact;
- facts in every layer refer to covers by typed hash, and `CoverArtPath(String)` is migrated to one;
- repair and cleanup count references from every layer, keeping a cover while anything refers to it;
- the console upload writes through the library store; `mdma recordings set --cover` is unchanged for the user.

Refs: ADR-039 §9.1, ADR-013, `components/library_service/src/service/cover_tests.rs`, `components/recordings_facts/src/layout.rs`.
