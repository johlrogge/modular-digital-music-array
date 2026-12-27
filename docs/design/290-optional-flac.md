<!-- The architect's design note for #290 (2026-12-27). Read-only investigation of develop 473de9cf. Times marked G are estimates. -->

# Optional FLAC at ingest, and compressing later

## 1. When conversion starts, and when a track can be used

| Path | When an ingest starts | Code |
|---|---|---|
| Console, Settings > Add music | **After the whole batch, and only when the user asks.** `upload()` sends the files one PUT at a time, then `uploadsDone`. Nothing is ingested until the user presses Ingest all (`POST /ingest-all`) or Ingest on a row. | `projects/mdma-console/static/js/addmusic.ts` (`upload`, the `ingestAll` effect); `projects/mdma-console/src/api/inbox.rs` `ingest_all` |
| mdma-share (SMB inbox) | **The same:** "Nothing is ingested automatically", so the user presses Ingest all in the console. | README "Mac network drive" |
| `mdma upload` | **Each file, as soon as its PUT returns** (`ingest_upload` after each upload), so conversion runs while the rest upload. Over ethernet a 70 MB PUT takes about 1 s and a conversion about 5 s, so the queue grows anyway. | `projects/mdma-cli/src/upload_send.rs` (module doc, lines ~482–570) |

Each path then gets `Pending` straight away for every file. One worker takes the jobs in order, one at a time (`convert_job`, `components/library_service/src/service/conversion.rs:984`).

**What the user sees, and why it hurts.** A track gets no facts, so it is not listed, playable or exportable, until its own conversion and checks are done. `store_converted` (conversion.rs:1054) calls `store_extracted` (`service.rs` ~4252), and that function writes the facts only at the end (`write_open_and_project_with`). Until then the inbox row says "ingesting".

In a batch of 100, track n waits for every track before it. At the measured 5.1–5.6 s idle (8.3 s while playing, `docs/design/289-ingest-speed.md`), the last track is listed after about 9–14 minutes.

Waveforms and PcmHash wait longer still. The identity lane's `ConversionGate` waits until the whole queue is empty (conversion.rs:308–335), and only then does the lane start, at 3–6 s per track.

So the real cost is not CPU. It is that **a track can't be used until it has been compressed, which the user never asked for.**

## 2. What "optional" means

**What the library needs from an ingest, and what still works without the FLAC.** An AIFF stored as it is already exists today: it is the path for files the encoder refuses (`store_as_it_is`, conversion.rs:1043), and six of those are on stage2.

| Need | AIFF stored as is |
|---|---|
| ContentHash (the entity key), dedup by hash | Yes: `settle`. Uploading the same AIFF again gives an exact duplicate, so `EncodedFrom` isn't needed. |
| Tags | Yes: `extract_metadata`. Tag facts come from the AIFF in both cases (ADR-037 decision 4). Unreadable tags still give file and name facts plus a warning. |
| AudioHash | Yes, at ingest (`identity_facts_for_blob` INGEST; AIFF rules in ADR-010). |
| PcmHash | Yes, later: the identity lane's item (the "plan what the track lacks" step). Conversion only computes it earlier. |
| Waveform and spectrum | Yes: the identity lane decodes AIFF through `audio_decoder` (ADR-037 4b, bit-exact). |
| The `aiff` APPLICATION block | Not needed. The original file *is* the blob, so GEOB, PRIV, MARK and the other chunks are kept untouched. |
| Cover | Yes: `try_extract_and_store_cover_art` runs on the blob whatever its format. |

**Playback, export and the bin already handle a stored AIFF.**
- Playback works through ADR-037 phase 4/4b (integer PCM via `aiff_pcm_layout`, everything else via symphonia).
- `/export?format=aiff` serves a plain AIFF blob within the CDJ limits as it is, with no transcode (`export_plan`, `projects/mdma-console/src/main.rs:1251`).
- The CDJ stick (ADR-045 item 4) turns every lossless source into plain AIFF through `audio_transcoder`. A FLAC needs a decode there; an AIFF is only re-muxed. The CDJ-2000NXS can't play FLAC at all, so for sticks AIFF is the cheaper format.
- The bin and purge have no format-specific code (`track_bin.rs`), and blobs are found by `FilePath`.

**Where the choice lives.**
- **Owner:** the library. It owns the ingest policy, and the choice is node configuration, not a fact about a track.
- **Type:** `enum LosslessStorage { AsUploaded, Flac }`, in `library_ipc_protocol` because it goes on the wire. It is stored in `/metadata/settings/ingest.json`, the place ADR-039 §7.3 planned for `normalize.json`.
- **Protocol:** `GetIngestSettings` and `SetIngestSettings`.
- **Console:** a two-way switch on Settings > Add music, where uploads happen ("Store lossless files: as uploaded / compressed to FLAC"). No new page.
- **One decision point:** conversion.rs:1012 becomes `if !(format.stores_as_flac() && policy == Flac)`. `stores_as_flac()` keeps meaning "can be stored as FLAC" (a property of the format), and the node policy decides whether ingest does it. The worker reads the policy when a job starts, so changing the switch in the middle of a batch affects the jobs that haven't started.
- **Default:** for Joakim (§6). The proposal is `AsUploaded` for a new node, and also for an existing node with no settings file. Tracks already stored as FLAC stay FLAC; nothing is converted back.

## 3. Compressing later

This is ADR-051 (`mdma library reconvert`, Proposed, not built: nothing in the code matches `reconvert`). It already describes the same verified encoder, the identity worker's lane, the budget from playback, the crash order, `Replaces`, the carried facts, and space freed in the summary. What's missing is a way to start it from the console and a figure for the possible saving.

- **The saving, folded once.** `library_projection` already folds `Format` and `FileSizeBytes` per track. A read in the projection (not in the console) gives the live owned tracks whose format `stores_as_flac()`: how many, and their bytes. The saving is shown as a range, "about X–Y GB", using Phase 9's FLAC/AIFF ratios of 0.56–0.73. The ratio lives as one constant beside that read.
- **Disk use:** the console already reads the music volume's free space for its 507 answer (`inbox_utils::FREE_RESERVE_BYTES`). Add the total.
- **Threshold:** once disk use passes it, the Add music page shows "N tracks stored uncompressed; compressing would free about X–Y GB", with a "Compress" button that starts the reconvert run and follows `GetIdentityBackfillStatus`.

**The smallest slice usable on stage2 is the switch alone (slice 1 below).** It removes the pain, and stage2's tracks already include AIFF blobs to test with. Compressing later is not needed for a node with space to spare: 2 TB holds about 29,000 16-bit AIFF tracks.

## 4. Cheaper alternatives

- **Make the track playable first and convert behind it.** This is ADR-051 run automatically after every ingest. It removes the wait, but each lossless track then **changes its ContentHash** minutes after it appears: `Replaces`, rewriting playlists, merge carry, and queue and playlist references to the old hash. That is all of ADR-051's machinery, plus a race with whatever the user just did with the track. It also keeps compression compulsory, which Joakim said he doesn't want.
- **Convert in parallel.** #289 §3 item 3 ruled this out: `Queue.current` is a single path, `settle` checks then stores, and staging needs twice the file size per job. With `-j3` already in place the gain is about 1.5 s per track.
- **The switch** is one branch plus a setting with its IPC and page, and it removes the conversion entirely: about 1 s per track (G: hash, AudioHash, cover, rename), so roughly 2 minutes for 100 tracks instead of about 9. **It removes the pain with the least code.**

## 5. Facts

No new fact. The stored format is already `Format`, and the size is `FileSizeBytes`. The saving is a fold over them in `library_projection`. The setting is node configuration in a file, like ADR-051's refusal records. `EncodedFrom` is written only when a conversion happens, as today.

## Recommendation: three vertical slices

1. **Switch: "store lossless as uploaded".**
   - Adds `LosslessStorage`, the settings file, `Get/SetIngestSettings` (library, gateway forwarding, `mdma_client`), and the switch on Add music.
   - Changes the one predicate at conversion.rs:1012.
   - Tests in memory: with `AsUploaded`, an AIFF or WAV ends as an AIFF or WAV blob with AudioHash and tag facts, gets no `EncodedFrom`, and its identity item is queued; with `Flac`, today's tests are unchanged. The seam is a `LosslessStorage` source handed to `ConversionConfig`, like `paced_by`, and read from the file only in `mdma-library`'s `main`.
   - On stage2: upload a batch of 5 AIFFs; the phase log shows no encode line, and each track is listed within about a second of its job starting.
   - **Left out:** a per-upload flag on `mdma upload`, and track replace (#244), although `AsUploaded` would let #244 store an AIFF synchronously.
2. **"Compressing would free about X GB".** The projection read, total disk, the threshold, and a note on Add music (always shown there; a toast or banner elsewhere is left out). Read-only, no button.
3. **"Compress" from the console.** Build ADR-051 (its lane, its merge, its refusal records), then the console button over `include_reconvert`. This is the costly slice and can wait until a node actually gets tight.

Briefs 1 and 2 are independent: 1 touches `conversion.rs`, the settings and IPC; 2 touches `library_projection` and a read. They share only the Add music page, so the console part of the later one rebases. The contract between them is that `Format` and `FileSizeBytes` stay as they are. Brief 3 depends on ADR-051 being accepted.

## Decision record

A new ADR rather than another amendment to ADR-037, whose title and decision 1 ("stored as FLAC") this reverses. ADR-037 already carries four amendments.

> **ADR-074: Lossless storage is the node's choice; compressing is a later action.** Status: Proposed, 2026-12-27 (Joakim, Ludwig 1476: "the tracks are there, I have space, I did not ask for conversion"). Amends ADR-037 decision 1 and its 2026-12-07 amendment ("everything lossless stored as FLAC"), and ADR-051 §8 (dedup --deep).
> New fact: in a batch of 100, conversion delays each track's listing by everything ahead of it in the queue (about 5–8 s each on stage2, #289), and nothing in the library needs the FLAC (identity, tags, waveform and export all work on the AIFF, ADR-037 phase 4).
> Decision: the library holds a node setting `LosslessStorage { AsUploaded, Flac }` in `/metadata/settings/ingest.json`, set from Settings > Add music. Ingest encodes a lossless file only when the format can be stored as FLAC and the setting says `Flac`; otherwise it stores the file as uploaded. Default: <Joakim>. Existing FLAC blobs are unchanged. Compressing later is ADR-051's reconvert, started by the user; the console shows the estimated saving, folded in `library_projection` from `Format` and `FileSizeBytes`, once disk use passes <threshold>. ADR-037's encoder, its checks and decisions 2–9 are unchanged whenever a conversion runs.
> Consequences: AIFF blobs become common rather than the exception, which makes CDJ export cheaper and the library larger. AIFF-C and refused files behave as before.

## 6. What only Joakim can decide

- **Default:** `AsUploaded` or `Flac`, for a new node and for an existing node with no settings file.
- **ADR-051's "dedup --deep runs reconvert by default":** should it follow the setting, so that `--deep` doesn't compress when the node says `AsUploaded`?
- **The disk-use threshold** for showing the saving (for example 80 %), and whether the note shows only on Add music.
- **Does `mdma upload` get a per-run override**, or does the node setting alone decide?
- **Whether slice 3 (building ADR-051) is wanted now** or waits until a node is tight.

## Measured on stage2 (2026-12-27, develop 7d03cad7)

The gateway had to be redeployed too: it decodes library requests with the shared protocol, so an old gateway answers "unknown variant `GetIngestSettings`" (a release ships all packages together). With no settings file the node answers `as_uploaded`; the first PUT writes `/metadata/settings/ingest.json`.

A batch of 5 altered AIFF copies (128, 128, 62, 62, 56 MB) via the node's `mdma upload`, "as uploaded": every job logged `Ingest stored as uploaded`, none an encode.

| file | size | queue wait | store_ms | took_ms | job start to listed |
|---|---|---|---|---|---|
| 1 | 128 MB | 2 | 627 | 1225 | ~600 |
| 2 | 128 MB | 28 | 593 | 1163 | ~570 |
| 3 | 62 MB | 603 | 535 | 816 | ~280 |
| 4 | 62 MB | 848 | 292 | 560 | ~270 |
| 5 | 56 MB | 865 | 277 | 530 | ~250 |

All 5 listed about 4 s after the first job started (about 26 s for 5 with FLAC; queue waits under 1 s against up to 13.8 s). Two blobs checked byte for byte against the uploads. The identity lane then gave each a PcmHash and a waveform, one every 5–7 s, the last about 27 s after the batch. With the setting on FLAC, one more (56 MB) encoded and verified as before in 4.2 s. The setting is back on "as uploaded"; the test tracks were purged.
