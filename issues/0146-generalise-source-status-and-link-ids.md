---
status: done
---

# Generalise SourceStatus and playlist-link ids before a second source

Moved from GitHub #146.
Labels: enhancement

ADR-038 §6.5 S3a added generic console routes under `/api/sources/:name/…`, but some still carry Bandcamp-shaped types:

- `GET /api/sources/:name/status` passes `SourceStatus` through raw; its fields (`auth`, `downloads_*`, `name: String`) only make sense for Bandcamp. ADR §6.5.2 says it must be generalised before a second source answers `GetStatus`.
- The picker join (`linked_to` in `projects/mdma-console/src/api/sources.rs`) and `PlaylistLinkInfo.bandcamp_id` use `BandcampPlaylistId`, which lives in the shared `source_protocol`.

Done when:

- `SourceStatus` is split into a generic core (name, version, auth or configured) and capability parts such as a downloads block under `Purchases` (or `GetStatus` moves under `Purchases`), before S3b builds UI on it;
- `PlaylistLinkInfo` gains `source_id: Option<String>` (serde default, additive), joined to `SourcePlaylistSummary.id`, before a second `PlaylistSync` source such as mdma-ytdlp;
- then `bandcamp_id` is retired and `BandcampPlaylistId` leaves `source_protocol`.

Done: eddb00f3 (feat(source)!: replace GetStatus with Purchases GetQueueStatus), 3f822c2d (feat(source): derive configured from ConfigPage and GetConfig), 45ac7bd5 (refactor(source): opaque source playlist ids on links) / components/source_protocol/src/lib.rs
