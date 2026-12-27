---
status: open
roadmap: library
---

# blob_path_for keeps an uppercase extension, breaking playback after restart

Moved from GitHub #46.
Labels: bug

`blob_path_for` in `components/library_service/src/service.rs` takes the `FilePath` fact's extension as is, while ingest writes the blob with the lowercase `AudioFormat::extension()` (`library_ingestion/src/pipeline.rs`). For `Track.FLAC` the projection derives `blobs/ab/<hash>.FLAC` but the file is `<hash>.flac`, so playback works after ingest and breaks after a restart.

Done when `blob_path_for` lowercases the extension, with a regression test on an uppercase `FilePath` fact.
