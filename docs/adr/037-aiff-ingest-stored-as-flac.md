# ADR-037: AIFF ingest stored as FLAC, verified lossless, original chunks kept in the blob

> Amended by ADR-074 (2026-12-27): whether a lossless upload is stored as FLAC is the node's choice, as uploaded by default; decision 1 and the 2026-12-07 amendment apply only when the node says FLAC.

## Status

Accepted, 2026-11-20 (Joakim decided). Implemented on develop (merged 2026-11-21, 3e260579); validated on hardware, see Phase 9 results.

- **Builds on:** ADR-003 (ContentHash entity key), ADR-004 (redeploy together), ADR-010 (AudioHash), ADR-012 (PcmHash), ADR-013 (duplicate merges).
- **Related:** ADR-034 (POPM rating stays in the `aiff` block until mapped), ADR-036 (waveforms).

## Amendment, 2026-12-27 (Accepted, Joakim, Ludwig 1469, 1472): the ingest worker's encoder takes its CpuBudget from the playback verdict (#289)

Decision 7 keeps nice 19 and the idle IO class. As in ADR-039 §5.7 and ADR-051 §3, the encoder asks the library's one playback verdict, the identity lane's (`ProbedPlayback`), and maps it to a budget in one place (`ingest_budget` in `library_service`; `Verdict::budget`, which the import uses, is unchanged):

- nothing plays (paused counts): Full, `flac -j(cores−1)`, the source hashes and the checks in parallel;
- a deck plays, a preview included, or a capture records: Full with at most 2 threads (`flac -j2`, the checks in parallel up to 2). Playback and the requests need at most two cores (Joakim, Ludwig 1472), and nice 19 still gives them the CPU first;
- no answer from playback: Quiet, `flac -j1`, hashes and checks in turn, since we cannot tell whether music plays.

It asks before `flac` starts and before the checks start, never during a run. One job at a time stays. An unreachable playback service costs about 2 s per ask (the probe's 500 ms timeout, and one retry on a fresh socket), about 4 s per file, and the ingest is then Quiet anyway. The worker logs one line when a job starts (its queue wait and attempt) and one per encode (each phase, and the budget at both points with what asking for it took, `encode_budget_ms` and `checks_budget_ms`).

Measured on stage2 (`docs/design/289-ingest-speed.md`): idle at `-j3`, 5.1–5.6 s per 70–75 MB AIFF (the design's estimate before was 8–11 s at `-j1`); while playing to the iFi DAC at `-j2`, 5.0–7.2 s per 61–87 MB, with PipeWire's xrun counter at 0 at baseline, with one ingest and with two at once, and the stream's busy time at most 27 µs of an 11.6 ms quantum. Never throttled (at most 55 °C).

## Amendment, 2026-12-19: every new file is stored by the background worker (#241)

A 905 MB FLAC was uploaded fine, yet `mdma upload` said `NOT ingested: Timed out`: `IngestFile` hashed and stored FLAC, MP3 and M4A on the request thread, and the clients wait 5 s (the gateway 10 s). Only AIFF and WAV answered `Pending`, and even they were hashed on the request. One path now; no timeout is raised and no size is special-cased. The request reads no file at all, and the one IPC thread is never held by a file:

- `IngestFile` and `IngestAll` check the path (`checked_inbox_file`) and classify the file by its name (`InboxFile::classify`: it exists, its extension is an ingestible audio format), and nothing more. A refusal (`Failure`: unsupported extension, a symlink, a file that is not there) is answered at once. Everything else is queued and answered `Pending`, whatever its format, and whether or not the library has it. A request whose job sidecar (`staging/jobs`) cannot be written is refused, so nothing accepted is lost by a restart.
- The worker (`convert_job`) is the one place that reads the file: `classify().hash()`, then the one dedup (`settle`: by content hash, then by `EncodedFrom` alias). A lossless file (AIFF, WAV) is then encoded as above; FLAC, MP3 and M4A are stored as they are (`store_as_it_is`, the same store as an AIFF the encoder refused, without the warning). Ends: stored, duplicate, source gone, retry, failed.
- The outcome is in the inbox listing and the status: `queued`, `converting` (the console and CLI word it "ingesting"), `retrying`, `failed` with its reason, and `done` with the hash. `done` carries `already_in_library` for a duplicate (nothing new stored, the inbox copy removed); it is a field of `ConversionState::Done` that is absent on the wire when false (no `IngestWarning` variant: that enum cannot decode an unknown one). A file that is not audio (a corrupt FLAC) is no longer a `Failure` of the request but a `failed` entry with the library's reason, and it is never retried (only the machine's errors are).
- `mdma upload` follows what it queued: it polls the status until each file is `done` or `failed`, prints the outcome, and counts a failed file in the exit status. It gives up waiting (not failing) after about 15 minutes without a file ending. `mdma inbox ingest --wait` shares the polling.
- The wire names stay (`ConversionState`, the `converting` tag, `conversions`).
- **Startup recovery has one rule for every format:** the jobs the sidecars describe resume. A file that only sits in the inbox is not ingested by a restart, AIFF or not (before, an AIFF without a sidecar was queued; nothing a client asked for lacks a sidecar).
- **The identity lane's `ConversionGate` pauses for every ingest now**, not only for conversions: while the worker holds a job, the identity lane waits for it, so a bulk upload of FLACs delays identity work until the queue is empty.
- **Gap (#244):** `ingest_file_internal`, used by track replace, still stores on the calling thread and refuses an AIFF or WAV (`ConversionPending`: nothing is queued, replacing a track takes a FLAC, MP3 or M4A). Track replace as an ingest job is #244.
- Compatibility: an older client against a newer library sees `Pending` for every new file, which it already handles for AIFF (an older CLI says "converting" and does not follow the file). A newer client against an older library gets the old synchronous answer, with its timeout for a large file.

## Amendment, 2026-12-07: WAV is stored as FLAC too (Joakim decided)

"Everything lossless should be stored as FLAC." The policy is one predicate, `AudioFormat::stores_as_flac()` (`components/audio_format`), true for AIFF and WAV. Ingest (`ingest_file_reporting`, since 2026-12-19 `settle` in the worker) and the startup recovery of pending conversions (`recover_conversions`) ask only that predicate; no other format check decides conversion.

- **Decision 1** covers WAV: a WAV that passes the acceptance check (5) is stored as a FLAC blob, otherwise as a WAV blob, unchanged. It uses the same worker, checks 5.1 to 5.4, refusal codes and warning as AIFF. The encoder keeps the non-audio RIFF chunks in the FLAC APPLICATION block `riff` (as it keeps `aiff` for AIFF), and `flac -d --keep-foreign-metadata` rebuilds the WAV byte for byte.
- **Still refused, so stored as WAV:** float WAV, WAVE_FORMAT_EXTENSIBLE with a non-PCM subformat or fewer valid bits than its container, containers over 4 bytes, and truncated or unreadable files. RF64 is not ingestible (PcmHash and the sniffer do not read it). The encoder's tests pin these refusals.
- **"A refusal is final"** (decision 5 and the AIFF-C notes) now means final at ingest only. A later reconvert (ADR-051, planned) retries it, for instance with a newer libFLAC.
- **Not affected:** the recordings layer (ADR-039: `mdma-usb`, capture, `wav_parts`) keeps its WAV parts as they are; this is the owned-library ingest only.
- Where the text above says AIFF about the conversion path, read "AIFF or WAV".

## Context

- **AIFF matters to the first end user, whose library is AIFF.** AIFF is export-only today:
  - `AudioFormat::is_ingestible` (`components/library_ingestion/src/pipeline.rs`) excludes it;
  - `components/inbox_utils/src/lib.rs` (`INGEST_EXTENSIONS`, `NON_INGESTIBLE_ERROR`) duplicates the policy.
- **Space.** Storing PCM uncompressed wastes about 30–45 % of the NVMe compared with FLAC.
- **ADR-012 anticipates this.** It expects AIFF→FLAC at ingest and makes PcmHash equality of source and output the acceptance check.
- **FLAC's tags can't hold everything an AIFF does:**
  - ID3 GEOB frames (Serato cue points and beat grid), PRIV (Traktor), POPM;
  - the AIFF chunks MARK, INST, APPL, COMT and ANNO.

  ffmpeg's `-map_metadata` and lofty's tag conversion both drop these.
- **libFLAC's `flac --keep-foreign-metadata`** stores every non-audio AIFF chunk verbatim in a FLAC APPLICATION block with the registered id `aiff`. `flac -d --keep-foreign-metadata` rebuilds the original AIFF byte for byte.
- **Today's identity support:**
  - PcmHash covers AIFF and AIFF-C `NONE`/`twos`/`sowt`, integer PCM, 1 or 2 channels (`audio_hash/src/pcm/aiff.rs`).
  - PcmHash on FLAC uses claxon. It refuses 32-bit and the depths that need FLAC bps code 000.
  - AudioHash v1 did not support AIFF. Phase 4 added it (ADR-010, amended 2026-11-20).

## Decision

1. **Convert when verified, otherwise store as AIFF.**
   - An AIFF that passes the acceptance check (5) is stored as a FLAC blob.
   - An AIFF that can't be converted or verified is stored **as an AIFF blob**, unchanged. No AIFF is left behind in the inbox.
   - Storing AIFF blobs requires:
     - AIFF playback (symphonia's AIFF support, enabled and tested);
     - AIFF rules in AudioHash v1, the same approach as WAV: hash the audio data range and ignore tag chunks, so those tracks get identity facts and waveforms (ADR-036);
     - export serving the AIFF unchanged.
2. **Encoding.**
   - It uses libFLAC: `flac -8 --keep-foreign-metadata`. (`--verify` was dropped on 2026-12-02, see the note at the end of decision 5.)
   - Every non-audio AIFF chunk is stored verbatim in the FLAC APPLICATION block `aiff`.
   - `mdma-library` depends on `flac`, version 1.5 or newer (was 1.4; raised 2026-12-02 for `-j N`, see ADR-039 §5.7, which also says when the encoder uses more than one thread).
3. **Tags for tools.** Vorbis comments and all PICTURE blocks are written with lofty from the AIFF's tag. They are a view for tools: cover extraction, export, rekordbox. The lossless record is the `aiff` block. The Vorbis comments are written from the same mapping table (the `tag_vocabulary` component) that the tag facts are read through: a field the source's tags state, under whatever key (an ID3v2 frame, a `TXXX` description in any case, an MP4 atom), is written under its one canonical Vorbis name, which the fact reader finds again. So check 5.4 compares like with like, and a field the reader maps can no longer be missing from the view. The standard name fields (title, artist, album, track, disc, year, genre) are not in the table: they still come from the file's chosen tag only, not from its other tags (a follow-up).
4. **Where facts come from.** `generate_facts` is split into `tag_facts`, `file_facts` and `name_facts`.
   - **Tag facts** (`tag_facts`) come from the source AIFF, read before conversion. They are only what the tags state: title, artist, album, track and disc numbers, year, BPM, key, genre, comment, catalog and encoder fields. They carry the content source.
   - **File facts** (`file_facts`) come from the stored blob. They are FilePath, AddedAt, Format, FileSizeBytes, BitDepth, Channels, SampleRate, DurationSeconds and DurationMs, Bitrate and HasAlbumArt. They carry the library source. HasAlbumArt is file-side because after conversion it describes the FLAC's PICTURE blocks.
   - **Name facts** (`name_facts`) are the title, artist and track number parsed from a file name when the tags state no title and no artist. They come from the original file name of the source, never from the staged, hash-named file. They carry the content source and are not part of the tag-fact comparison in check 5.4.
5. **Acceptance.** Every check runs on the final file, before it enters `blobs/`:
   1. COMM channels, rate and frames equal STREAMINFO.
   2. PcmHash(AIFF) equals PcmHash(FLAC). Claxon decodes this, independently of libFLAC.
   3. `flac -d --keep-foreign-metadata` rebuilds a file whose SHA-256 equals the AIFF's ContentHash.
   4. The tag facts read from the FLAC equal those read from the AIFF. Only tag facts are compared (not file or name facts). The FLAC's PICTURE blocks match the AIFF's APIC frames in count, type, MIME type and bytes. One exception: `EncoderSoftware` facts in the FLAC that the AIFF does not state are ignored, because lofty reads the Vorbis vendor string (libFLAC, or empty once the tags are rewritten) as one.

   If any check fails, the file is **refused** and decision 1's fallback applies: the AIFF is stored as AIFF, and the reason is logged and shown in the ingest result. With today's PcmHash and libFLAC that covers:
   - float and compressed AIFF-C;
   - more than 2 channels;
   - bit depths other than 8, 12, 16, 20 and 24. These are exactly the depths claxon decodes (libFLAC writes the others with the STREAMINFO fallback, which claxon does not take), so 32-bit is refused;
   - non-integer sample rates;
   - any rebuild mismatch;
   - **every AIFF-C, with libFLAC 1.5.0** (the only version tested; libFLAC-version dependent, and the Pi's version has to be checked in phase 0/9). `twos` fails at encode (`can't handle AIFF-C compression type`). `NONE` and `sowt` encode but fail check 5.3 (`stored main chunk length differs from written length`), with or without FVER and ID3, whatever the compression name. A libFLAC that handles AIFF-C turns these into conversions with no code change;
   - tags lofty cannot read. lofty 0.18.2 skips the pad byte of an odd-length `COMT` chunk twice and loses its place (`no "SSND" chunk`), so the tag facts cannot be read and the file is refused. Phase 4 makes AIFF-blob ingest tolerate unreadable tags (file and name facts only, with a warning in the ingest result), so no AIFF is left behind. Whether a newer lofty fixes this has not been verified (the registry cache here holds the index only, up to 0.25.5, no sources); upgrading is a separate change.

   **Note, 2026-12-02 (Joakim decided): no `--verify`.** `flac --verify` decodes the encoder's own output in memory and compares it with what the encoder read. Check 5.3 is strictly stronger: it rebuilds the file with `flac -d` and compares every byte of the result, through the SHA-256, against the hash taken while the file was read from the card (the stage pass of ADR-039), so a copy damaged after it was read is caught as well as a wrong encode. (The bytes as the card gave them are the trust anchor: a bad read from the card is not detectable without a second read of it.) With 5.3 mandatory, `--verify` could only repeat part of it, at the price of a decode inside the encode step (which took 95.6 s with `-8 --verify` for a 2.1 GB part on stage2, on one core). Checks 5.2 and 5.3 now run in parallel with the hash of the FLAC, and the source's hashes are taken while the source is read anyway (the stage pass of ADR-039 for a recorder's WAV) or, for the library path, by two reads in parallel (ContentHash and PcmHash). The checks and their refusal codes are unchanged, and the FLAC is still proved against the hashes of the source. What changes is where the hashes come from: for a recorder's WAV a copy that was damaged after it was read is caught by 5.2 or 5.3 and then, as the WAV is kept as it is, by the re-hash of the staged file, which refuses it as a copy mismatch rather than keeping a WAV.

   **Refusal vs environment.** Only a refusal, which is about the file, gives an AIFF blob. A failure of the machine (no `flac`, or one older than 1.4; staging-directory or staged-file I/O; a `flac` that cannot be started or is killed) is an *environment error*: the ingest stays pending and is retried, and the file is not stored as AIFF because of it. The encoder returns the two as separate error kinds.
6. **Identity.**
   - The blob's ContentHash is the entity key.
   - A new fact `EncodedFrom(ContentHash)` records the source AIFF's hash. It is multi-valued and united on merge (ADR-013), and it is part of the ingest dedup set. Re-ingesting the same AIFF is then a duplicate, with no decode.
   - PcmHash is written at ingest for converted tracks.
7. **Where it runs.**
   - Conversion runs on a background worker at nice 19 / idle IO, never on the IPC thread.
   - It stages in `/music/staging/<source-hash>.flac`.
   - Phase 6's startup sweep removes `*.encoding.flac`, `*.rebuilt.aiff` and orphaned `<hex>.flac` in staging, and never promotes a leftover.
   - The order is: blob rename, then facts, then removal of the source.
   - A queued job keeps the request's writer and facts in a sidecar, `staging/jobs/<hash of the path>.json`, until it ends stored or its file is gone; the startup sweep leaves that directory alone and re-queues from it (an orphan sidecar is removed).
   - On SIGTERM or SIGINT `mdma-library` stops the worker after the job in hand. An encode can outlast the supervisor's wait: `sv stop` waits 7 s and reports a timeout; the process is killed only by `sv force-stop` or the system shutdown. The library bounds its own wait (3 s) and exits; the `flac` child dies with it (`PR_SET_PDEATHSIG`), and the startup sweep removes what an interrupted encode left in staging.
   - The ingest protocol gains a pending state.
8. **The source AIFF** is deleted after a successful, verified conversion. Check 5.3 proves the FLAC rebuilds it byte for byte.
9. **Same audio, different bytes.** A retagged AIFF, or an MDMA-exported AIFF re-imported, becomes a new track with an equal PcmHash. It is handled by the ADR-013 dedup scan, which offers the merge for confirmation.

## Why

- Lossless decoding is bit-exact, and check 5.3 proves the original file can be recovered byte for byte: the audio and every chunk. Deleting the source loses nothing, and no metadata sidecar or archive copy has to be kept consistent.
- One acceptance rule replaces a per-variant table. Widening PcmHash later widens what converts.
- Facts from the source mean the conversion can't change what the library knows.
- Falling back to an AIFF blob means no user file is left behind.

## Testing

- **No fixture files in the repo.** AIFF files are built in memory at test time by the `audio-fixtures` component (`components/audio_fixtures`, dev-dependency only). `AiffBuilder` makes synthetic tones or noise at 8 to 32 bits, mono or stereo, AIFF or AIFF-C (`NONE`, `twos`, `sowt`). Depths that are not a multiple of 8 are left-justified in their byte container. The builder adds extra chunks and an `ID3 ` chunk (v2.3 and v2.4). The ID3 tag carries TIT2/TPE1/TALB/TCON/TDRC (v2.4) or TYER (v2.3)/TRCK/TPOS/TBPM/TKEY/COMM/TXXX (two)/USLT/POPM, two APICs (front and back), a GEOB "Serato Markers_" and a PRIV "TRAKTOR4". Extra chunks are MARK/INST/COMT/ANNO, including an odd-length chunk with its pad byte. Refusal cases are fl32, ulaw, 3 channels and 32-bit. The builder makes `twos`, `NONE` and `sowt` files because PcmHash reads them, but with libFLAC 1.5.0 none of them converts (decision 5): the encoder's tests pin the refusal per codec, and a libFLAC that fixes it flips them to verified. The builder's tests parse its output with lofty, and `audio_hash` tests read it back with PcmHash.
- **No real, copyrighted audio in the repo.** An ignored test runs the full conversion and verification against local real files given by an environment variable, `MDMA_REAL_AIFF_DIR`:
  - a Bandcamp release downloaded as `aiff-lossless`, which covers the common case;
  - a Beatport download, which covers most of the rest.

## Consequences

- FLAC blobs carry the original chunks. Cover art is stored twice: inside the ID3 chunk and as a PICTURE block.
- AIFF blobs exist for unverifiable files. Playback, AudioHash, waveforms and export must handle them.
- **No space saving for AIFF-C**, while libFLAC cannot round-trip it. Phase 9 measures how common AIFF-C is in the real libraries.
- MDMA AIFF exports (16-bit for sources of 16 bits or less, 24-bit otherwise, ≤48 kHz) PcmHash-match the stored FLAC. Exports resampled from >48 kHz do not (ADR-012).
- `MusicValue` gains `EncodedFrom`, and the ingest protocol gains a pending state. Per ADR-004, gateway, library and console redeploy together.
- **Cost** (to be measured on a Pi): about 10–15 s per 6-minute 24-bit track, in the background.
- **Future:** export may hand back the original AIFF for blobs with an `aiff` block, including Serato/Traktor data, instead of re-muxing with ffmpeg.

## Alternatives considered

- **ffmpeg AIFF→FLAC.** It drops GEOB, PRIV, POPM and the AIFF chunks, and the library does not ship ffmpeg.
- **A sidecar of the ID3 chunk.** A second file to keep consistent, and it misses MARK and INST.
- **Keep the AIFF in `archive/`.** No space saved.
- **Leave unverifiable AIFFs in the inbox.** Rejected by Joakim: a pity to leave them behind when AIFF playback is not hard.
- **PcmHash-only acceptance.** It proves the audio, not the metadata.

## Phased plan

0. **Packaging:** `depends="flac>=1.4"` for `mdma-library`. Devops checks `flac --version` (1.4 or newer) on a Pi, and that `--keep-foreign-metadata` works with AIFF.
1. **Generated fixtures:** the in-memory `AiffBuilder` of the `audio-fixtures` component (`components/audio_fixtures`), no files and no regen script.
2. **Refactor:** split `generate_facts` into `tag_facts` / `file_facts` / `name_facts`, with no behaviour change.
3. **The verified encoder:** `encode_aiff_to_flac(src, staging) -> Result<Verified, Refusal>`. Its acceptance also compares the FLAC's picture count and types with the AIFF's APIC frames.
4. **AIFF blob support** (done 2026-11-20):
   - AudioHash v1 AIFF rules (ADR-010 amendment);
   - symphonia AIFF playback (the `aiff` feature was already on in `audio-decoder`; now tested);
   - export pass-through (`export_plan` in the console, tested);
   - ingest tolerates unreadable tags: `generate_facts_tolerant` gives file facts (stream properties from `COMM` via `audio_hash::stream_info`, any compression) and name facts plus a typed `IngestWarning`, shown as text in the `IngestResult::Success` message (no protocol change; a typed field comes with phase 6). `HasAlbumArt` is left out, as unknown. Only AIFF is tolerated (widening it to other formats would change their behaviour and is a separate decision); if `COMM` is unreadable too the ingest still fails;
   - export: `format=original` always passes through; `format=aiff` serves an AIFF blob directly only when it is plain AIFF (not AIFF-C) within the export limits (rate ≤ 48 kHz, depth ≤ 24, the transcoder's rule), otherwise it transcodes.

   **Known limits of symphonia 0.5.5** (found in phase 4; resolved for integer PCM by phase 4b, which no longer sends those files to symphonia; float and µ-law/A-law AIFF-C and AIFF with more than two channels still use symphonia):
   - AIFF-C `twos` and `sowt` play at 16 bits only (`NONE` at 8, 16, 24, 32), and plain AIFF only at 8, 16, 24, 32 bits (not 12 or 20), so an AIFF blob outside these returns a decode error at playback. Block-aligned `SSND` (non-zero `offset` or `blockSize`) is unsupported too.
   - It takes the `SSND` chunk length, which includes the 8-byte header, as the sample byte count. When another chunk follows `SSND` (typically `ID3 `), the first 8 bytes of that chunk are decoded as audio: 4 extra 16-bit samples (about 0.1 ms of noise) at the very end of the track, and the reported length is that much too long. The real samples are intact. The audio-decoder test pins this.

4b. **AIFF integer-PCM playback through `audio_hash`'s PCM layout** (fixes symphonia 0.5.5's 16-bit-only `twos`/`sowt` and its SSND-length tail). Our own decode path for integer AIFF and AIFF-C `NONE`/`twos`/`sowt`, using the layout PcmHash already reads. **Phase 8 is gated on 4b**: AIFF is not made ingestible until blobs play correctly.
   **Done (2026-11-20):** `audio_hash::aiff_pcm_layout` exposes the exact layout (byte order, container bytes, significant bits, channels, rate, frames, sample byte range) from the same parser PcmHash uses. `audio_decoder::AudioSource` chooses its backend in one place: integer-PCM AIFF/AIFF-C (1 or 2 channels) is decoded from that layout; everything else uses symphonia unchanged. Results: every depth from 8 to 32 bits plays bit-exact in plain AIFF and AIFF-C `NONE`/`twos`/`sowt`; the frame count and duration are exact (no tail after a trailing `ID3 ` chunk); seeks are frame-exact; a seek past the end gives end of stream. An AIFF whose `SSND` length disagrees with `COMM`'s frame count is refused at open (stricter than symphonia).
5. **`MusicValue::EncodedFrom`,** with a golden wire test.
6. **The library service:** the conversion worker, staging, crash order, `EncodedFrom` in the dedup set, PcmHash at ingest, and the pending state in the protocol.
7. **An export round-trip test.**
8. **Enable AIFF:**
   - `is_ingestible`;
   - `inbox_utils` derives from it, removing the duplicate;
   - integration tests.

   **Done (2026-11-21):** `AudioFormat::is_ingestible` is true for AIFF (`.aiff`/`.aif`, any case). `AudioFormat` now owns the extension list (`extensions`, `ingestible_extensions`), and `inbox_utils` derives everything from it (its `INGEST_EXTENSIONS`, `AUDIO_EXTENSIONS` and `NON_INGESTIBLE_ERROR` are gone; the policy lives in a small dependency-free `audio_format` component that `library_ingestion` re-exports and `inbox-utils` depends on, so clients don't pull in the ingestion pipeline). Upload type detection is typed (`inbox_utils::Upload { Zip, Audio(AudioFormat) }`) through the one container sniffer, `audio_format::sniff`, which `audio_hash` also uses; this adds M4A uploads. The console serves the upload `accept` list in `GET /api/inbox` (`accept`), so `addmusic.js` no longer lists extensions. The phase-6 bridge (`ConversionConfig::accepting_aiff`, `InboxFile::validate_accepting`, the AIFF filter in startup recovery) is removed: there is one validation path. Tests: an AIFF ingested through the default config ends as a FLAC blob with `EncodedFrom`, `PcmHash` and the FLAC's format fact; ZIP extraction takes AIFF.
9. **On a Pi:** time real AIFFs, both Bandcamp and Beatport, and record the results here.

## Phase 9 results (2026-11-24, stage2)

- **Setup:** Raspberry Pi 5 (stage2, NVMe), develop build 3e260579, flac 1.5.0. Six AIFF files uploaded through the console:
  - 3 from Beatport (`ENCODEDBY=Beatport`, PNG covers): Jon.K, Ghost Rider, Alexskyspirit;
  - 3 from Bandcamp `aiff-lossless` downloads: Semodi, Wax Assassin, ØSC.
- **Conversion:** all 6 converted to verified FLAC (no refusals, no AIFF blobs). Jobs ran serially, about 8–14 s per file. Compression ratios (FLAC/AIFF) were 0.56–0.73.
- **Fidelity:** tags and embedded pictures survived, the `EncodedFrom` fact is present, and the staging directory was left clean.
- **Dedup path:** the 3 Bandcamp AIFFs also existed as Bandcamp FLACs from a full collection sync.
  - AudioHash differed (different encoders). PcmHash matched exactly for all 3 pairs after `mdma library identity backfill --pcm` (801/801 tracks).
  - `mdma library dedup` listed them as "needs confirmation: a copy has no item id" (decision 9).
  - Merged with `mdma library dedup merge <bandcamp> <converted>`, the Bandcamp copy as winner. The winners now carry Source=bandcamp, ItemId, PcmHash and EncodedFrom. The converted blobs went to the archive (3 files, 158 MB).
- **Open question (no decision):** the scan's default winner is the newest `added_at`, which is the converted copy, not the copy with an ItemId. Whether the default should prefer the copy with an ItemId is undecided.
- **Problems found, filed as issues:**
  - #139: console upload has a whole-batch 500 MiB limit and hangs silently; Bandcamp files show in the inbox; ingest-all races.
  - #136: `bandcamp.conf` was root-owned (fixed on develop).
  - #140: Bandcamp sync counters are wrong, and the collection is fetched 3 times.
- **Not covered:** AIFF-C prevalence (see Consequences) was not measured by this test; no refusal case occurred.
