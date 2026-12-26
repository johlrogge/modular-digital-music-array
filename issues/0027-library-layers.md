---
status: done
---

# Library layers: temporary and exploratory track collections

Moved from GitHub #27.
Labels: enhancement

Architecture brainstorm. Layers are named groups of tracks that can be switched on and off, and views compose them; the main library becomes an optional base layer. The driving case is ytdl as a source: tracks searchable while crate-digging but kept out of the curated library, some promoted, most dropped as a unit. Other layers: a party session, a mood or mix working set, a guest's collection.

Open questions: can a track be in several layers; is promotion a move or an extra tag; is a crate-digging track the same entity as the one later bought on bandcamp; layers as persisted facts (probably); does ytdl write to a layer by default.

Done is a design settled before ytdl lands, so the main library isn't the wrong default. Related: #26 (remove a single track).

Done: settled in ADR-038 (Library layers).
