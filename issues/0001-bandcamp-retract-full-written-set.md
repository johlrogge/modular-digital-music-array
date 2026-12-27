---
status: dropped
why: untouched; changed Bandcamp labels or genres are rare, and Bandcamp is becoming optional.
---

# bandcamp: retract scope covers only 5 attributes; expand to the full bandcamp-written set

Moved from GitHub #1.
Labels: enhancement

On a bandcamp force-resync, `library_service::is_retractable_bandcamp_attribute` matches only Album, Title, Artist, TrackNumber and Year. The ingest path (`components/library_ingestion/src/fact_generator.rs`) writes many more (Label, genres, StyleDescriptor, Bpm, Key, Isrc, BandcampUrl, Comment, CoverArtPath and so on). If upstream changes one of them, the old value survives next to the new one under last-writer-wins, and stale tags show.

Done when the resync retracts every bandcamp-written fact except identity (ItemId, Source, FilePath) and content-derived ones (Format, BitDepth, Channels, SampleRate, FileSizeBytes, Bitrate, DurationSeconds), with a test showing that a changed Label or genre replaces the old one.

Closed without doing: untouched; changed Bandcamp labels or genres are rare, and Bandcamp is becoming optional.
