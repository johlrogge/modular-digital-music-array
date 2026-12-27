---
status: dropped
why: polish or refactor, untouched since November.
---

# Share one hex encoder across crates

Moved from GitHub #103.

Hand-rolled lowercase hex encoding is copied in `library_ipc_protocol` (`PlaylistVersion::of`), `acid_protocol`, `acid_service`, `wifi_config` (`to_hex`), `music_primitives` (`prefixed_hash.rs`), `audio_hash` (twice), and test code in `audio_hash/src/pcm/real_fixtures.rs` and `projects/mdma-playback/src/server.rs`. `library_ingestion` uses `hex::encode`, though `hex` isn't a workspace dependency.

Done when one choice is made (`hex` as a workspace dependency, or a helper in a small primitive component) and every copy uses it.

Closed without doing: polish or refactor, untouched since November.
