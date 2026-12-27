# ADR-074: Lossless storage is the node's choice; compressing is a later action

## Status

Accepted, 2026-12-27 (Joakim, Ludwig 1476, 1479). From the architect's note for #290 (`docs/design/290-optional-flac.md`). Slice 1, the switch, built on `feature/lossless-storage`.

- **Amends:** ADR-037 decision 1 ("stored as FLAC") and its 2026-12-07 amendment ("everything lossless stored as FLAC"); ADR-051 §8 (`dedup --deep`).
- **Builds on:** ADR-037 (the encoder, its checks and decisions 2–9, unchanged whenever a conversion runs), ADR-051 (reconvert, the later compress action), ADR-039 §7.3 (node settings under `/metadata/settings/`), ADR-056 (tests in memory).
- **Relates to:** #290 (storing lossless uploads as FLAC should be the user's choice), #289 (ingest speed).

## Context

- A beta tester uploaded a batch of AIFFs and waited about a minute per track: "the tracks are there, I have space, I did not ask for conversion" (Joakim, Ludwig 1476).
- **New fact:** in a batch of 100, conversion delays each track's listing by everything ahead of it in the queue (about 5–8 s each on stage2, #289). One worker takes the jobs in order, and a track gets no facts, so it is not listed, playable or exportable, until its own conversion and checks are done. The identity lane waits for the whole queue.
- **Nothing in the library needs the FLAC.** Identity (ContentHash, AudioHash at ingest, PcmHash from the identity lane), tags, waveform and spectrum, cover, playback (ADR-037 phase 4/4b), export and the CDJ stick all work on a stored AIFF or WAV. That is already the path for a file the encoder refuses (`store_as_it_is`).

## Decision

1. **The library holds a node setting** `LosslessStorage { AsUploaded, Flac }` (`library_ipc_protocol`, inside `IngestSettings`), kept in `/metadata/settings/ingest.json`, the path built in one place from the library's metadata directory. It is read and set with `GetIngestSettings` and `SetIngestSettings` (through the gateway, `mdma_client`, and the console's `GET`/`PUT /api/settings/ingest`), from Settings > Add music: "Store lossless files: as uploaded / compressed to FLAC".
2. **Default: `AsUploaded`**, for a new node and for an existing node with no settings file (Joakim, Ludwig 1479). A file that cannot be read or parsed is an error, logged and answered, never silently the default.
3. **One decision point.** Ingest encodes a lossless file only when the format can be stored as FLAC (`AudioFormat::stores_as_flac()`, a property of the format) and the setting says `Flac`; otherwise it stores the file as uploaded. The worker reads the setting when a job starts, so a change in the middle of a batch affects only the jobs not yet started. A lossless job whose settings cannot be read waits and is retried (the machine's error); a job that needs no setting runs.
4. **The phase log says which path ran.** An encode logs `Ingest encode` as before; a lossless file stored as uploaded logs `Ingest stored as uploaded` (file, format, `store_ms`) and no encode line.
5. **Existing FLAC blobs are unchanged.** Nothing is converted back.
6. **Compressing later is ADR-051's reconvert, started by the user.** The console shows the estimated saving, folded in `library_projection` from `Format` and `FileSizeBytes`, once disk use passes 80 % (on Add music). Not built in slice 1.
7. **`dedup --deep` does not reconvert** (Joakim, Ludwig 1479: "deduping is not the same as recompressing"). This replaces ADR-051 §8's "dedup --deep includes reconvert by default". When duplicates differ in format, the FLAC copy may be preselected as the one to keep (not built here).
8. **No per-run override on `mdma upload`.** The node setting alone decides.

ADR-037's encoder, its checks and decisions 2–9 are unchanged whenever a conversion runs.

## Why

- The switch removes the conversion from the user's wait entirely: about 1 s per track (hash, AudioHash, cover, rename) instead of 5–8 s plus everything ahead in the queue, with the least code (one branch, a setting, its IPC and a control on an existing page).
- Making the track playable first and converting behind it would change each track's ContentHash minutes after it appears (`Replaces`, playlist rewrites, a race with the user), and would keep compression compulsory, which Joakim does not want.
- Converting in parallel was ruled out in #289 §3.

## Consequences

- AIFF and WAV blobs become common rather than the exception. CDJ export gets cheaper (an AIFF is only re-muxed, a FLAC needs a decode), and the library takes more space: 2 TB holds about 29,000 16-bit AIFF tracks.
- `EncodedFrom` is written only when a conversion runs, as before. No new fact.
- Under `Flac`, AIFF-C and refused files behave as before: stored as uploaded, with the `StoredAsAiff` warning naming the refusal. Under `AsUploaded` no encode is tried, so an AIFF-C is stored as uploaded like any lossless file, with no warning.
- A node that wants today's behaviour sets "compressed to FLAC" once.
