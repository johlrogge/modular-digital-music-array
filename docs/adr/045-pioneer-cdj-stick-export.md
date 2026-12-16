# ADR-045: Pioneer CDJ stick export

## Status

Proposed, 2026-12-06. Points marked **Decided** are Joakim's (2026-12-06); the rest is the architect's proposal. Open questions are at the end.

- **Amends:** ADR-036 (the envelope, see its amendment of 2026-12-06; P8 is replaced by B2 below).
- **Builds on:**
  - ADR-005: the rekordbox round-trip contract (MDMA is the primary; no Pioneer facts in the library).
  - ADR-010: AudioHash.
  - ADR-039: mdma-usb and registered media roles.
  - ADR-036: waveform analysis.
  - ADR-034 §1: energy to stars (`Stars::from_energy`, reused).
  - ADR-019 §4 and §6: unregistered media are never written; MDMA deletes only what it owns.
  - ADR-016: client-collected facts (Phase C read-back).
- **Related:** cdj-media (Joakim's own repo, an independent library that writes a Pioneer `export.pdb`, ANLZ files and artwork). Its issue #2 is "check the envelope length against frames, not whole milliseconds"; its issue #3 is "take the artwork from the cover embedded in the audio file".

## Context

- **Goal.** Write a USB stick that a CDJ-2000 or CDJ-2000NXS plays without rekordbox, from MDMA's data: tracks, playlists, beat grids, cues, key, rating, waveforms and artwork.
- **cdj-media works.** A stick built only by cdj-media from MDMA's data loads and plays on both players: BPM, grid, bars, hot and memory cues and playlists show, and the players re-analyse nothing. Waveforms were flat placeholders in B1; B2 writes real envelopes. `examples/mdma_export.rs` in cdj-media is a reference for the whole flow.
- **cdj-media's input** is `ExportBuilder` and `NewTrack`: `add_track`, `add_playlist`, `add_folder`, `add_to_playlist`, then `build()` (in memory) and `write_to(root)`. `add_track` validates everything up front and refuses a bad track without changing anything.
  - Audio is plain big-endian AIFF (not AIFC) or WAV, at the source's bit depth (16 or 24) and rate (44.1 or 48 kHz), under 4 GiB. MP3 is not supported yet (it needs a PVBR index).
  - The CDJ-2000/NXS cannot play FLAC.
  - cdj-media never reads or writes audio; MDMA copies the bytes to the paths `audio_destinations()` gives.
  - File and folder naming belongs to cdj-media (FAT32 sanitising, 48 UTF-16 units, collisions).
  - `write_to` refuses to overwrite any file, so a re-export clears `PIONEER/` and `Contents/` first. There are no in-place updates.
  - The envelope is `Envelope::new(peak, bands)` with 150 entries per second and exactly `ceil(frames·150/rate)` entries of the exact audio written to the stick. `add_track` refuses any other length.
- **The waveform is not served by the store.** ADR-036's store holds envelopes of the library's blobs. The stick's audio is a converted copy (FLAC and MP3 become AIFF, rates above 48 kHz are resampled, MP3 and AAC are trimmed differently), and the entry count must match the written file. So the envelope has to come from the written AIFF.
- **A0 is built** (`mdma waveform analyse`, ADR-036 amendment): the envelope as JSON for cdj-media's calibration against rekordbox's own waveforms for the six `cdj-media-hw1` tracks.
- **Existing pieces to reuse:**
  - `mdma rekordbox export` (`projects/mdma-cli/src/rekordbox.rs`) already downloads tracks from the node, transcoded on the server to AIFF with the cover embedded, through `ExportFormat::Aiff(PcmQuality::CDJ)` (at most 48 kHz, depth kept).
  - `Stars::from_energy` (ADR-034).
  - The beat-grid and cue facts, and `audio_transcoder` (`pcm_bitrate_kbps`, `pcm_output_size`).
  - MDMA does not supply artwork (no cover-store lookup).

## Decision

Items 1, 4, 5, 6 and 7, and the grid and key rules, are **Decided**. The `Cdj` role, the staging, and the cue and rate edge rules are **Proposed**.

1. **One pipeline, two places (Decided).** The user chooses where the stick is built: on the laptop or on the Pi. Both call `pioneer_export::plan(selection, root, options)` (the preflight, whose warnings the caller shows before anything is downloaded) and then `build_stick(plan, stage)`. `stage` is a function argument (how the audio gets to the stick), not a trait.
   - **Laptop:** `mdma cdj stick <playlist…> --to <mount> [--replace] [--dry-run]`. It downloads the audio like the rekordbox export does.
   - **Pi:** an mdma-usb job on the shared low-priority worker with CpuBudget (ADR-039), started from the console's "Make CDJ stick" button. It transcodes locally from the blobs with `audio_transcoder`, as the render job does.
     - **Proposed:** the medium must be registered with a `Cdj` role (ADR-039 §2.5), because unregistered media are never written (ADR-019 §6).
     - Writing a CDJ stick is added to ADR-039 §3's list of read-write mounts.
     - Clearing `PIONEER/` and `Contents/` goes beyond ADR-019 §4's manifest-only deletion. That is acceptable for a medium the user gave the `Cdj` role, and every replace is confirmed.
2. **Components.** `waveform` (ADR-036, amended) and a new `pioneer_export`, the only user of cdj-media. `pioneer_export` holds the mapping to `NewTrack`, an `aiff_pcm` reader and the pipeline. *(Amended 2026-12-10: ADR-057 adds `pioneer_import`.)*
3. **Mapping.**
   - **Tags:** title, artist, album, album artist, genre, label, comment, ISRC, year, track and disc number, date added. Passed raw: cdj-media sanitises file and directory names; tags are stored as given, and MDMA must not sanitise them.
   - **Key (Decided, amended 2026-12-07, Joakim):** a flag, `--key-notation camelot|standard|open-key`, **default Camelot** (`8A`). This supersedes the earlier fixed standard notation with flats (`Am`, rekordbox's default), which stays available as `standard`; `open-key` is `1m`. The conversions are music_primitives' own. `mdma rekordbox export` (the XML) is unchanged and does not share this function. The summary names the notation used.
   - **Rating:** `Stars::from_energy` (ADR-034 §1.4), reused, not copied.
   - **Grid:**
     - `Grid::Constant { first_beat, tempo: round(bpm·100) }` for a 4/4 BeatGrid fact;
     - `Grid::None` when there is no grid, the grid is not 4/4, or the tempo varies (Decided: a wrong grid is worse than none).
   - **Cues:**
     - hot cues 0–2 go to slots A–C;
     - hot cues 3 and up become memory cues, counted in the report (Proposed);
     - `Loop{length_ms}` becomes `CueSpan::Loop{start, start+length_ms}`;
     - positions are ms in the facts today; any stored as samples later convert as `round(samples·1000/rate)`;
     - a cue at or past the end is dropped and reported;
     - labels and colours are not written (no PCO2 in Phase 1).
   - **Audio fields** come from the written AIFF's COMM chunk, never from the source:
     - duration = `floor(frames·1000/rate)` ms;
     - rate and depth as written;
     - bitrate = `pcm_bitrate_kbps` (rate × depth × channels / 1000);
     - `file_size` from the file, which must be under 4 GiB.
   - **`aiff_pcm`** reads COMM and SSND of the plain AIFF that MDMA wrote. It feeds the analyser interleaved f32 (`x / 2^(bits−1)`) with no decoder, so the frame count is exactly COMM's.
4. **Audio (Decided for the format and depth).**
   - **Format:** FLAC and MP3 become plain big-endian AIFF (FORM/AIFF, not AIFC) through `ExportFormat::Aiff(PcmQuality::CDJ)` with `Cover::FromSource`. AIFF and WAV sources go through the same path. FLAC to AIFF at 44.1/48 kHz is bit-exact PCM. *(Amended 2026-12-14: lossy stays lossy; MP3 and M4A are to be copied as they are once cdj-media writes them; see the amendment below.)*
   - **Rate:** 44.1 and 48 kHz are kept. Above 48 kHz goes to 48 kHz (88.2 kHz also goes to 48 kHz). The transcoder never upsamples, so any other written rate (for example 32 kHz) skips the track, and the skip is reported (Proposed).
   - **Format choice (amended 2026-12-14):** `mdma rekordbox export` uses the same per-category choice as `mdma export` (`--format`, or `--lossless-format` / `--lossy-format`; lossy stays lossy unless `--format` says otherwise, with a warning per lossy file converted). `mdma cdj stick` still writes every track as AIFF; it takes no format flag yet.
   - **Depth:** the source's 16 or 24 bits; deeper sources become 24. A lossy source (MP3, AAC) has no depth and becomes **16-bit**, dithered (**Decided** 2026-12-07; `audio_transcoder::output_shape`, one rule for this export and `mdma rekordbox export`).
5. **Artwork (Decided, revised 2026-12-08).** MDMA produces the JPEG and cdj-media stays format-only: `NewTrack.artwork` takes any JPEG and checks only its start marker. (The earlier decision, that cdj-media reads the cover embedded in the AIFF and resizes it, cdj-media#3, is dropped.)
   - **Source:** the node's own cover route, picked as the console picks it: `/covers/<hex>` when the track has a cover-store hash, else `/cover/<content hash>`. A 404 means no cover; a failed fetch is a warning. Fetched by the CLI before the stage, into `StickTrack.cover`.
   - **Conversion:** `pioneer_export::artwork_jpeg`, a pure function: decode PNG or JPEG, scale to fill 240 by 240 and centre-crop (the aspect ratio is kept; the longer side loses its edges), encode a **baseline** JPEG (SOF0) at quality 85. 240 by 240 is a safe size until rekordbox's own is confirmed on hardware.
   - **Failures:** a cover that cannot be decoded or encoded leaves the track without artwork and is counted and listed in the summary; it never fails the stick. A track without a cover is not a failure.
   - **`--no-artwork`** skips the fetch and the conversion.
   - **Dependency:** the `image` crate, default features off, features `jpeg` and `png`, spelled in `pioneer_export`'s `Cargo.toml` (the generated workspace manifest drops `default-features = false`).
6. **Envelope (Decided).** Computed from the AIFF as written, never read from the `.wfm` store.
   - **Format:** cdj-media's ADR-021:
     - 150 entries/s;
     - entry `i` covers `[floor(i·rate/150), floor((i+1)·rate/150))`;
     - length `ceil(frames·150/rate)`;
     - peak = max `|x|` over all channels;
     - low/mid/high filtered per channel at 200 Hz / 2.5 kHz (2nd-order Butterworth), max over channels;
     - f32 in 0..=1, clamped.
   - **Same analyser as the store** (ADR-036, as amended).
   - **Phasing:** B1 writes `Flat`; B2 computes the envelope.
   - **cdj-media#2 (resolved in 0.1.0):** `add_track` used to check the length against `ceil(ms·3/20)`, which can be one entry off the frames-based count; it now takes `frames` and checks `ceil(frames·150/rate)`.
7. **Dependency (Decided).** cdj-media, tag `0.1.2` (no `v`; calibrated waveforms, the table 19 row so INFO and artwork show on the NXS, `NewTrack::tempo` and artwork), used only in `pioneer_export`. It is pinned by tag, which `Cargo.lock` resolves to a commit (`b8d4f71149afbd7ce4de3f2ca54ac1291890c5a4`): `cdj-media = { git = "https://github.com/johlrogge/cdj-media", tag = "0.1.2" }` (0.1.0 was pinned by `rev`), spelled in the crate's `Cargo.toml` and in `Polylith.toml`. Local co-development uses an uncommitted `[patch]`; `just ci-check-deps` refuses committed path dependencies.
8. **No facts and no state (Decided).** The export writes nothing to the library (no Pioneer data) and keeps no exchange base, because nothing is read back yet.

The pipeline:

1. **Preflight:**
   - the root is a mounted vfat file system; others are refused on the Pi and warned about on the laptop (the CDJ-2000 does not read exFAT);
   - if `PIONEER/` or `Contents/` exist, the run needs `--replace` or the console's confirmation, and the prompt says the players' history on the stick is lost;
   - free space is checked with `pcm_output_size` per track; with `--replace` it counts the old and the new content, because the old content is deleted only after the build;
   - any leftover `<root>/.mdma-cdj-staging/` is removed;
   - `--dry-run` stops here and prints the plan.
2. **Stage:** tracks are de-duplicated across playlists by content hash. Each is staged as `<root>/.mdma-cdj-staging/<n>.aiff`, by download or local transcode (Proposed: on the stick, so no file is written twice). Rate, depth and size are checked here.
3. **Envelope:** `Flat` in B1; from the staged file with `waveform` in B2 (streamed; `Flat` on failure or with `--no-waveforms`).
4. **Add:** `add_track` per track; a refused track changes nothing in the builder and is skipped and reported. Then each playlist is added at the root, with its entries in order (a folder tree comes later).
5. **Build, then touch the stick:** `build()` runs in memory. Only after it succeeds:
   - delete `PIONEER/` and `Contents/`, and only those (Decided);
   - `write_to(root)`;
   - rename each staged file to `audio_destinations()` (`as_stick_path().under(root)`), on the same file system, so no copy;
   - fsync, then remove the staging directory.

   A failed build leaves the old stick untouched.
6. **Report:** counts of tracks, playlists and bytes; skips and dropped cues with reasons; track names to stderr per skip, as in the rekordbox export.

## Alternatives considered

- **Read the envelope from the `.wfm` store.** Rejected: the written file differs from the stored blob (conversion, resampling above 48 kHz, MP3/AAC trimming), and the entry count must match exactly.
- **A trait for the stage.** Rejected: there are two functions, not two kinds of thing; a function argument is enough (Polylith swaps same-interface components at build time).
- **Pi only, or laptop only.** Rejected by Joakim: the user chooses.
- **cdj-media resizes the cover embedded in the AIFF (cdj-media#3).** Rejected (revised 2026-12-08): cdj-media stays format-only; MDMA converts the cover (item 5).
- **Stage on the laptop's disk.** Rejected: every file would be written twice and the laptop would need free space the size of the stick.
- **Incremental stick updates.** Not possible: cdj-media writes fresh exports only.
- **Vendoring cdj-media, or a path dependency.** A path dependency cannot build in CI, and vendoring forks the library. A tag pin keeps one source.
- **Writing Pioneer data into the library.** Rejected (ADR-005): MDMA is the primary and holds no Pioneer facts.

## Consequences

- A stick can be made from MDMA alone, on a laptop or on the Pi, and the CDJs show waveforms once B2 lands.
- **The git dependency:**
  - CI fetches it at build time: CI builds online with cargo and caches `~/.cargo/git` keyed on `Cargo.lock`;
  - xbps never fetches: the void-packages templates are metadata only;
  - CI must be able to read the repo (public, or a token);
  - it ends up in the macOS, x86_64 and aarch64 CLIs and in mdma-usb;
  - no new package dependency (mdma-usb already has ffmpeg and flac);
  - cdj-media is edition 2024 with rust-version 1.85, so the devenv toolchain must be at least 1.85.
- Every export is a fresh write of `PIONEER/` and `Contents/`; play history the players wrote on the stick is lost, which is why the confirmation says so.
- **Hardware checks before relying on it:**
  - an AIFF with an embedded ID3 cover plays on both players;
  - MP3 to AIFF cues line up;
  - the chosen key spelling displays.

## Phases

- **A0:** the analyser plus `mdma waveform analyse`, with JSON for the 6 test tracks (built).
- **B1:** `pioneer_export` plus `mdma cdj stick` on the laptop, with flat waveforms, and a hardware run.
- **B1-Pi:** the Pi path (the `Cdj` role in mdma-usb, the job, the console "Make CDJ stick" button with progress and the replace confirmation). When the job lands, `build_stick` gets a progress and cancel callback per track, `FnMut(Progress) -> ControlFlow<()>`; there is none today (the CLI only prints from its stage function).
- **B2 (done, the pin is 0.1.2, calibrated):** real envelopes, computed in `pioneer_export` from the staged AIFF.
  - The PCM is streamed in chunks into `waveform::EnvelopeBuilder`; the peak and the low, mid and high bands go to `Waveform::Envelope`. The length is `ceil(frames·150/rate)`, checked against cdj-media's own count.
  - A track whose analysis fails, or whose envelope cdj-media refuses, gets `Flat`; the report counts both outcomes. A stick is never failed for it.
  - `--no-waveforms` keeps `Flat` and skips the extra read of each file.
  - cdj-media 0.1.1 brings the calibrated mapping (values only); the pin is bumped.
  - 0.1.2 recalibrates the overview waveform on 85 tracks (values only).
- **B3 (done):** artwork as item 5 says, with `--no-artwork` and a summary line of how many tracks have artwork and how many covers could not be used.
  - **Tempo without a grid (cdj-media#6):** `NewTrack::tempo` is the library's BPM; with `Grid::None` it becomes the row's BPM, and with a grid the grid's tempo wins inside cdj-media, so the mapping sets it whenever the track has a BPM. The summary counts tracks that have a BPM but no grid. A library BPM is never 0 (20.00 to 999.99), which cdj-media refuses.
- **C:** read back the players' history from the stick before any replace (cdj-media's typed history tables, mapped by file path to content hashes, as client-collected facts, ADR-016).

## B1 as built (2026-12-07)

- **Only a recognisable export is replaced.** `PIONEER/` and `Contents/` are deleted, with `--replace`, only when `PIONEER/rekordbox/export.pdb` exists or an MDMA incomplete-marker (`.mdma-cdj-incomplete`) does. A `Contents/` that is the user's own is refused even with `--replace`, and a symlinked `PIONEER` is removed itself, never followed.
- **Incomplete sticks.** The marker is written before the first destructive step and removed after the last; a failure in between is reported as "the stick is incomplete; run again with --replace".
- **File system.** `storage_primitives::fs::fs_kind` (`statfs`: `f_type` on Linux, `f_fstypename` on macOS). Not vfat is refused on the Pi and warned about on the laptop; a root that is not a mount point is warned about.
- **Space.** Sources of unknown depth are refused only when they cannot fit at 16 bits, and warned about between the 16- and 24-bit sizes.
- **Durability.** Files and their directories are fsynced; the report says to eject the stick before unplugging.
- **Tags.** One helper (`export_tags`) gives the genre, label, year and comment of both the rekordbox export and the stick. *(Amended 2026-12-14: it reads only the node's projected `TrackInfo`, the single fold of ADR-063 §4.1, never raw fact history; the album artist and ISRC come from it too.)*
- **Key spelling.** `KeyNotation` (`key.rs`): Camelot (default), Open Key, or standard, which is `Key::to_short_flat` (`Abm`, `Bb`). The `rekordbox-hw1` fixture holds `Abm` and `C` in standard notation and no sharp key, so sharps are still unconfirmed on hardware.

## Amendment 2026-12-08: cdj-media 0.2.0, mono-sum envelopes

- The pin is cdj-media 0.2.0, which recalibrated every waveform constant on **mono-sum** envelopes: peak, low, mid and high are computed from (L+R)/2; the rms is unchanged. The API did not change (values only).
- Why: rekordbox draws from the mono sum. Fitting on mono-sum envelopes brings the PWV3 height error (MAE) from 1.81 to 0.36.
- So `components/waveform` has one path: `EnvelopeBuilder` and `envelope` always take the mono sum. The loudest-channel mode and `mdma waveform analyse --mono-sum` are removed; the JSON's `mix` is always `"mono-sum"` (version stays 1). Loudest-channel envelopes would map too high with 0.2.0.

## Amendment 2026-12-10: cdj-media has a second user

- Item 2 says `pioneer_export` is "the only user of cdj-media". That is no longer true: ADR-057 adds `pioneer_import`, a pure reader of `export.pdb` and ANLZ for the rekordbox stick import.
- The pin stays one tag for both components; a bump is checked against the export and the import.

## Amendment 2026-12-14: lossy stays lossy on the stick (Decided; waits for cdj-media)

- **Decided** (Joakim, 2026-12-14): on a stick written by `mdma cdj stick`, a lossy track stays lossy. This replaces item 4's "FLAC and MP3 become AIFF" for lossy sources, once cdj-media can write them:
  - lossless sources (FLAC, WAV, AIFF) become AIFF as in item 4;
  - MP3 and AAC (M4A), which the players play, are copied to the stick byte for byte;
  - lossy formats the players cannot play (OGG Vorbis, Opus, WMA) become 16-bit AIFF as today, with the same lossy-to-PCM warning `mdma rekordbox export` prints (one wording, `lossy_to_pcm_warning` in the CLI), worded for the stick.
- **Where the rule lives.** It is the stick's own constraint (what the CDJ-2000/NXS plays), so it is `pioneer_export`'s "stick format of a track", not the exports' `--lossless-format` / `--lossy-format` resolution.
- **Blocked on cdj-media.** cdj-media 0.4.0 cannot write an MP3 or M4A track: `export::AudioFormat` is `Aiff` or `Wav` only, and `track_dat` always writes a zero `PVBR` (the MP3 seek index), which its own ADR-015 calls wrong for MP3 ("MP3 export needs a caller-supplied PVBR"). rekordbox writes a non-zero PVBR for every MP3 on the reference stick. MDMA does not work around it: a `.mp3` behind an AIFF row or a zero PVBR is a stick that only looks right, and MDMA never writes pdb or ANLZ bytes itself (cdj-media owns the format). Until cdj-media ships it, item 4 stays in force and every lossy track is written as AIFF. The request is cdj-media#9 ("Export MP3 and M4A tracks").
- **What MDMA does once cdj-media takes MP3/M4A:**
  1. `pioneer_export` picks the stick format of each track from its source extension (`audio_transcoder::FormatCategory` and the list above), and the staging path carries the matching extension; `cdj stick` downloads `ExportFormat::Original` for a kept track and AIFF otherwise.
  2. The audio fields come from the written file, as item 3 says, through a container-neutral reader: the AIFF reader for AIFF, and for MP3/M4A `audio_decoder`'s Symphonia source (the decoder MDMA already has; no new one): rate, channels, frames, and the bitrate from the stream.
  3. The waveform analysis keeps taking PCM: a kept MP3 is decoded with the same Symphonia source into `EnvelopeBuilder`; `analysis` does not see the container. The copied file is never changed; the test is that the stick's bytes equal the source's.
  4. `map_track` takes those container-neutral audio fields, writes the file type cdj-media offers and the `.mp3` / `.m4a` file name.
- **Timeline (open, hardware check).** `audio_decoder` decodes gaplessly: it trims the LAME encoder delay and padding, so its frame count is that of the trimmed audio. It is not known whether the CDJ's MP3 decoder trims. The grid and cues are the track's (rekordbox is the master of grids and analysed the MP3 itself), so they are on the timeline rekordbox and the players use. The frame count and envelope written for a kept MP3 must be on that same timeline: decode untrimmed if the players do not trim. To check on hardware: a click-track MP3 with a LAME tag, a hot cue on a click, compared on the CDJ. The same question applies to today's MP3-to-AIFF path: ffmpeg trims by the LAME tag, so a rekordbox grid may be one encoder delay (about 1105 samples, 25 ms at 44.1 kHz) early on the AIFF.

## Amendment 2026-12-16: a re-export keeps the audio that is still on the stick (#226, #227)

Item "incremental stick updates: not possible" stays true of `PIONEER/` (cdj-media writes fresh exports only, and it is rebuilt every time). The audio is MDMA's, and it is the expensive part, so an export to a stick that already holds one keeps the audio files that would come out the same, and skips their download, conversion and writing.

- **What is remembered: a service fact about the source track** (ADR-035; no new protocol request, no new `MusicValue`). Key `media.placed-<volume-id>`, one per (track, volume); the library's current value of a key is the latest written. Value, JSON: `{path, size, written_at, settings, volume_label?}` (`storage_primitives::PlacementFact`).
  - `path` is relative to the volume's root, `/`-separated; `size` is the file's size; `written_at` is unix seconds, taken after the audio is on the stick; `settings` is what the bytes were made with; `volume_label` is for people only.
  - The fact is generic: it says that MDMA put an exported file at a path on a volume, nothing of any player's format (ADR-005), so a plain USB sync (ADR-019, mdma-usb) can write the same fact.
  - The CLI writes the facts after the export, best effort (a failure is a warning; the next export writes that track again), under the source `mdma` / origin `CdjStick`. Only audio written, or kept and moved, is written: a kept file that stays where it is was renamed, not rewritten, so what is remembered of it is still true.
- **Volume identity is the volume's serial, not its label** (two sticks may both be `MDMA_TEST`). Linux: the device number of the mount looked up in `/dev/disk/by-uuid` (the FAT volume serial, `0123-4567`), no privileges. macOS: `diskutil info -plist`, `VolumeUUID`; for FAT that UUID is derived from the serial and is **not** the serial, so the same stick has one identity on Linux and another on a Mac: switching platform writes everything once (the help says so). A file system without a serial, or a platform that cannot tell, remembers and keeps nothing; the export warns and writes everything.
- **`settings`** is the transcoder's `key_token` (container, resolved rate and depth), `OUTPUT_VERSION`, and the tags the node embeds, as one function (`ExportMetadata::of_track`, used by `/export` and by the key). The cover is fixed by the source's content hash because `/export` uses `Cover::FromSource`; if it ever takes its cover from elsewhere (`Cover::File`), the cover's hash must join the key.
- **The decision is metadata alone, never a read of the file.** A file is kept when its recorded path is under `Contents/` (a path outside is never ours to move), through no symbolic link, the file exists with the recorded size, its modification time is not later than `written_at`, and `settings` equals the track's now; one file is kept for one track only. This is an assumption, not proof: a file edited in place to the same size, with its time put back, passes. `--force` writes every track again (and records fresh facts) and is the way out of the guess. The modification time of a FAT file is local time as the mounting machine reads it; a machine with another idea of the zone sees the file as modified and writes it again (the safe error).
- **The dry run uses the same decision** and reports "N already on the stick, M to write" with the estimate of the bytes to write. The estimate uses the library's bit depth and channel count when it knows them (#227: it assumed 24 bits for every lossless source), so it is the audio plus the transcoder's allowance for headers and tags; an embedded cover is not in it ("about"). Free space is checked for the tracks to write only. The summary of a real export reports kept and written counts and bytes.
- **Order relative to the wipe, and crashes.** The old export is not touched until `build()` succeeds. Then, under the incomplete marker: the kept files are moved (renamed, same file system) into the staging directory, the old `PIONEER/` and `Contents/` are deleted (so audio no longer in the export goes with them), the new export is written, and each audio file, kept or staged, is renamed to the path cdj-media chose. A failure in between leaves the marker, and the kept files are in the staging directory, which the next run removes: they are gone, and the next run (with `--replace`, as the error says) writes them again, since the facts no longer find them. A skipped track never deletes a kept file before the stick is touched.
- **A kept file is still read once**, for its audio fields and its waveform (cdj-media's `add_track` takes the frame count and the envelope, and an envelope does not fit in a fact). That read is the remaining cost of a kept track (the download, conversion and write are gone), and `--no-waveforms` avoids it. cdj-media 0.5.0 already takes `Waveform::Previews` in `add_track`, so only a reader is missing: until cdj-media can hand back a track's waveforms from an existing export by its audio path (johlrogge/cdj-media#11, "Read a track's waveforms from an existing export by its audio path"), this stays.

## Open questions

1. **Key spelling:** flats only (`Abm`, `Bb`) or rekordbox's mix of sharps and flats (`F#m`, `Dbm`)? Check against the hw1 rekordbox export.
2. ~~**MP3 depth**~~ **Decided** (2026-12-07): lossy sources are exported as 16-bit AIFF with dither, for both exports; lossless keeps its depth.
3. **Variable tempo:** the library has no fact or grid kind that says a track's tempo varies. Until one exists, every 4/4 BeatGrid maps to `Grid::Constant`.
4. **Can CI read the cdj-media repo?**
