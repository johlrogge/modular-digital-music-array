# ADR-044: mdma-capture — recording a live input on the node as WAV parts in a spool

## Status

Accepted, 2026-12-05. Joakim decided the five open questions of #177 on 2026-12-05: format, same-device playback, auto-adopt, the cap, and purge. The rest is the S2 design, marked **Proposed** where it is not yet decided. S0 (the hardware spike on stage2), S1 (`wav_parts`) and S2a (the service core on a fake input) are implemented. S2b, S2c, S3 and S4 are planned.

- **Amends:** ADR-041 §1 and §5. While a recording holds a device that is also a sink, the sink's rates narrow to the recording rate (§7 below, S2c).
- **Builds on:**
  - ADR-039: §1.5 (mdma-usb is the only writer of `recordings`), §4 (Describe, `writes`, capabilities), §5 (verified FLAC takes, crash order), §6.4 (parts joined by TimeReference), §11 (bin and purge).
  - ADR-040: views are JS, view-models are Rust (`recordings_view` capture lines, the S4 console button).
  - ADR-042: services share files as `mdma`, and every write is atomic and durable (write, sync, rename, sync the directory).
- **Issue:** #177.

## Context

- **Joakim wants to record on the Pi** from a USB audio interface, the same way he records on the Tascam DR-40X today. The result should end up in the recordings layer next to the card imports (ADR-039).
- **S0 on stage2 (2026-12-05), with the DR-40X as the interface:**
  - It is a full-speed USB 1.1 device (0644:8065) that captures S24_3LE, 2 channels, **48 kHz only**.
  - Its PipeWire node is both a source and a sink. It has no ALSA capture gain and no input selector; level and input are set on the recorder itself.
  - `pw-record` gave a real 24-bit file at about 1 % CPU.
- **The clock finding.** While mdma-audio played 44.1 kHz on the Fosi Q6, the Fosi **drove the graph** and the Tascam source followed it. A recording made that way is not proven bit-exact: PipeWire may resample or correct drift between the device and the file.
- **Permissions.** The PipeWire socket `/run/pipewire/pipewire-0` is `_pipewire:_pipewire 0775`. A user outside that group cannot connect.
- **The DR-40X splits a long take** into files of 2,146,404,096 bytes. mdma-usb's import already understands parts joined by a bext TimeReference (ADR-039 §6.4).
- **Joakim's answers (2026-12-05):**
  1. Rate and depth are settable where the device offers them; otherwise use what the device reports. The Tascam shows up as 16-bit when its menu says 16.
  2. Playback and recording on the same device: yes, when available. The recording rate holds for the session and playback follows it.
  3. Adopt automatically after stop: yes.
  4. Use the Tascam's cap exactly: yes.
  5. A purged capture cannot be restored: yes.

## Decision

1. **A separate process, `mdma-capture`.**
   - It is a new project and an optional xbps package. It listens on `ipc:///run/mdma/sources/capture.sock` and the gateway discovers it.
   - Describe: name `capture`, capabilities `{Capture}`, **`writes: []`** (ADR-039 §4.2).
   - Protocol (`capture_protocol`): `CaptureRequest { Start { device?, rate?, bits? }, Stop, Status, Inputs }` and `CaptureResponse { Status, Stopped, Inputs, Error }`, tagged `op`. They travel in `SourceRequest::Capture`, with `Capability::Capture` and `RequestKind::Capture`.
   - `Start` answers once the stream runs (1 s timeout), or with a typed `CaptureError`.
   - CLI: `mdma recordings record start|stop|status|inputs`. Clients address the capability, not the name (ADR-039 §4.4).
   - **One session at a time.** The session runs on the node and does not depend on the client that started it.
   - Status reports: elapsed frames, current part and part count, free space, dropped frames, per-channel peak and clip count since start, and the clock verdict (§6).
2. **The spool: `/music/capture/<session>/`, WAV parts at the DR-40X cap, plus a manifest.**
   - The session id is the UTC start time, `20261205T101500Z`, so ids sort by time and are safe as file names. The package's INSTALL creates the spool, owner `mdma`.
   - **Parts.** Each part is a PCM `fmt` chunk plus a bext chunk whose **TimeReference is the part's first frame in the stream**. A part rolls over on a frame boundary at `PartCap`, by default 2,146,404,096 B (`wav_parts::DEFAULT_PART_CAP`, the DR-40X split). Joined, the parts equal the stream byte for byte. That is the shape mdma-usb already imports, so adoption reuses the card path.
   - **`manifest.json`** (`CaptureManifest`) flattens `wav_parts::SessionManifest` (format, cap, parts, state `Recording | Finished | Interrupted`, start time) and adds: `device`, `end: StopReason { Requested, DiskFull, DeviceLost, WriteFailed }`, `dropped_frames`, `first_drop_frame`, `clips`, `clock` and `ever_not_exact`. It is written atomically and durably (`private_file::write_file_atomic`).
3. **mdma-capture writes no facts. mdma-usb adopts, and stays the only writer of `recordings`** (ADR-039 §1.5).
   - The spool is a hand-off directory, like a card in the recorder's slot. mdma-usb adopts a finished or interrupted session with `RecordingsRequest::AdoptCapture { session }` (S3). Per part it runs the ADR-039 §5.3 crash order: stage, FLAC, verify, rename into `takes/`, then facts.
   - The recording is stated directly from the manifest: one recording, N parts in manifest order, no `group_chains` guessing.
     - Origin profile: `mdma-capture`.
     - `RecordedReading::At`: the session start.
     - `ImportRecord`: carries the part name.
     - Device: a UUID minted once per PipeWire `node.name` in `/metadata/capture/inputs.json` (mdma-usb's, settings not facts, like the ADR-039 §2.5 registry), with `node.description` as its name.
   - **The spool's WAVs are deleted only once their takes are proven** (verified and their facts written). The session directory goes last.
   - Adopting takes mdma-usb's job slot. **Recording never does.**
   - `CpuBudget` (ADR-039 §5.7) counts an active recording as playing (`Quiet`).
4. **The real-time path: a ring, a writer thread, and drops that are counted, never hidden.**
   - **The RT half** (`capture_session::Producer::push`) is called from the input's callback.
     - It pushes only whole frames into a lock-free SPSC ring sized for about 30 s at the session's rate and frame size, allocated at Start.
     - It never allocates, locks, logs or blocks (as ADR-041 §7).
     - Frames that do not fit are **dropped and counted** (`RtCounters`: dropped frames, the stream offset of the first drop, callbacks, missing buffers, driver id and graph rate), all in atomics.
   - **The writer half** is a thread that loops `Recorder::pump()` then `park_timeout(10 ms)`. It pops into a buffer allocated once, repacks S24-in-32 to 3-byte 24-bit, meters peaks and clips (a sample at ± full scale counts as a clip), and writes through `PartWriter`.
   - **A drop is never padded with silence and never left out of the record.** The count and the first offset go into status, the manifest and the `SessionSummary`. The recording continues, so a drop shows up as a gap that is reported.
   - **When a session ends by itself** (DiskFull, WriteFailed, DeviceLost), the writer stops the input at once and the drop counts are frozen at that moment. Later reaping cannot inflate them.
5. **Durability and space.**
   - **Checkpoint every 5 s of audio** (`CHECKPOINT_SECONDS`, every `rate × 5` frames). At each checkpoint the writer:
     - rewrites the open part's RIFF and data sizes and fsyncs it;
     - rewrites the manifest;
     - reads the free space (an injected `FreeSpace`).

     A power cut loses at most the audio since the last checkpoint plus what was still in the ring.
   - **Start needs two hours of audio plus the floor** (`required_space`: 2 × bytes per hour of the file layout + `DISK_FLOOR`). Otherwise Start answers with a typed refusal and creates no directory.
   - **The floor is 2 GiB** (`DISK_FLOOR`). At a checkpoint below it the session ends with `StopReason::DiskFull`. The node is never filled up, so the library, logs and adoption keep room.
   - **Startup repair** (`repair_spool`, before the socket opens) handles every session left in `Recording`:
     - truncates each part to whole frames;
     - rewrites its header sizes;
     - deletes stubs with an incomplete header;
     - rebuilds the part list from the files;
     - marks the session `Interrupted`.

     The repaired audio is a bit-exact prefix of what was captured. The result is logged per session, and repair is idempotent.
6. **The device's own format, and a verdict on the clock.**
   - **No conversion, ever:** no resampling, no dither, no channel mixing, no float.
   - `choose_format(offered, rate, bits)` picks from what the device offers. The default rate is the highest offered at or below 96 kHz; the default depth is the deepest offered.
   - `--rate` and `--bits` are honoured **only when the device offers them**. Otherwise Start answers `UnsupportedFormat` and does not substitute anything.
   - Format mapping:
     - S16LE → 16;
     - S24LE (3-byte) → 24;
     - S24_32LE → 24 (repacked, which drops only the padding byte);
     - S32LE → 32;
     - F32 and big-endian formats are refused.
   - **The capture device should drive the graph.** Stream properties (S2b, **Proposed**, to be verified on hardware):
     - `media.category=Capture`, `media.role=Production`;
     - `target.object=<node.name>`, `node.dont-reconnect=true`;
     - `node.rate=1/R`, `node.lock-rate=true`, `node.latency=1024/R`;
     - `resample.disable=true`, `channelmix.disable=true`;
     - **no** `node.force-rate` (it forces the rate of the whole merged graph and could silently resample another node, mdma-audio's playback) and no group properties.
   - **The verdict** is read from `spa_io_position` in `io_changed` (the clock id and rate, stored in atomics):
     - `BitExact { driver }` when the driving node belongs to the capture device and the graph rate equals R;
     - `NotBitExact { driver, graph_rate }` otherwise;
     - `Unknown` before the first buffer.
   - **The recording continues whatever the verdict.** The manifest and summary keep `ever_not_exact` once it has been true, and mdma-usb carries it into the recording's facts at adoption (S3).
7. **Playback on the capture device is allowed, and the recording rate holds** (Joakim, answer 2; S2c; amends ADR-041).
   - While a session records, mdma-capture publishes `{ device, rate }` in `/run/mdma/capture/clock.json` (**Proposed**). If the playback sink is that device, mdma-audio narrows its `SinkRates` to `{ rate }` before `plan_stream`. Playback then follows the recording, resampled by the engine (ADR-041 §3), and the outcome is visible as `Resampled`.
   - **The rate never changes mid-recording.** The narrowing is lifted when the session ends.
   - **Until S2c**, Start refuses when the capture device's sink is open at a different rate (S2b, `CaptureError::SinkAtOtherRate`: a sink of the same `device.id` whose negotiated `Format` rate is not R). Single-rate devices such as the DR-40X are unaffected, because both sides are already 48 kHz.
8. **Adopt automatically after stop** (Joakim, answer 3).
   - A session that reaches `Finished` (for any `StopReason`) or is repaired to `Interrupted` is adopted with no user action.
   - **Proposed (settle in S3):** mdma-capture sends `AdoptCapture { session }` to the `Recordings` capability once the final manifest is written, and does not wait for the reply. mdma-usb also sweeps the spool at its own start for any session it missed.

     The trigger cannot live in the client, because `DiskFull` and `DeviceLost` end a session with no client present. This is a notification, not a fact write, so §3 still holds. If it is lost, the sweep catches it.
9. **A purged capture cannot be restored** (Joakim, answer 5).
   - A card import keeps a second copy on the card until Clear card (ADR-039 §8.4). A capture has no medium: the spool's WAVs are deleted once adopted (§3), so the takes are the only copy.
   - Bin and Restore work as for any recording (ADR-039 §11). **Purge deletes the audio for good.** The purge confirmation must say so for a recording whose origin is `mdma-capture` (S4).
10. **The input is swapped at build time; there is no trait** (Polylith build-time polymorphism).
    - The `capture-input` interface is free functions plus one type: `list_inputs() -> Vec<InputInfo>`, and `open(spec, producer, counters) -> CaptureInput { clock(), stop() }`. It has two implementations:
      - `capture_input_fake` (dev profile): a counting pattern pushed through the same `Producer::push`, only when a test calls `produce`. It has no thread and no clock, so tests are deterministic.
      - `capture_input_pipewire` (production profile, S2b): the real stream.
    - **The production profile must pin `capture-input = components/capture_input_pipewire`**, and the production member list is checked so a release can never ship the fake. Without the pin, cargo-polylith silently resolves an unselected interface to its only implementation; johlrogge/cargo-polylith#19 asks for that to be an error.
    - `capture_session` is pure: the ring, the recorder, the manifest, repair, `choose_format` and meters. It works on the injected `FreeSpace` and the directory the caller gives it.
    - pw-dump parsing moves out of `audio_output` into `pipewire_dump` (S2b). `audio_output` re-exports it, and capture adds `parse_sources`, the sample formats and `device.id`.
11. **The service user reaches PipeWire through chpst groups** (S2b).
    - The run script: `chpst -u mdma:mdma:audio:_pipewire` with `PIPEWIRE_RUNTIME_DIR=/run/pipewire`, as mdma-audio does. `chpst -u` sets the supplementary groups listed and ignores `/etc/group`, so **the run script is what grants access**.
    - INSTALL also runs `usermod -a -G audio,_pipewire mdma` (for tools run as `mdma`) and creates `/music/capture`.
    - The template depends on `pipewire`, `wireplumber` and `libspa-alsa`.

## Slice plan

| Slice | What |
|-------|------|
| S0 | Hardware spike on stage2 (done): DR-40X 48k S24_3LE, real 24-bit, ~1 % CPU; the clock finding. |
| S1 | `wav_parts`: writer, rollover at the cap, bext TimeReference, repair (done). |
| S2a | `capture_protocol`, `capture_session`, `capture_input_fake`, mdma-capture on the fake, `recordings_view` capture lines, CLI (done). |
| S2b | `pipewire_dump` extraction, `capture_input_pipewire`, the driver properties and verdict, the production pin, packaging, stage2 verification (below). |
| S2c | Same-device playback on multi-rate devices: `clock.json` and narrowed `SinkRates` (§7). |
| S3 | `AdoptCapture` in mdma-usb, the inputs registry, the start sweep, `CpuBudget`, `ever_not_exact` into facts. |
| S4 | Console record button; purge wording for captures. |

**S2b stage2 checks:**
- (a) A known PRBS through a null-sink virtual source, recorded while mdma-audio plays 44.1k on the Fosi: the verdict must match what a byte comparison shows.
- (b) The DR-40X while the Fosi plays: the verdict must be `BitExact`.
- (c) If the DR-40X loops USB playback back into capture, a PRBS round trip on the device itself.

**Before S3:** check whether the `library_projection` recordings fold requires an `ImportRecord` for every take.

## Alternatives considered

- **ALSA directly (`hw:` open, no PipeWire).** Rejected.
  - It is bit-exact by construction, but it takes the card exclusively. A device that is both source and sink (the DR-40X) could then not be played through PipeWire, which conflicts with answer 2.
  - It would also mean a second audio stack beside mdma-audio's.
  - It stays the fallback if S2b cannot make the capture device drive the graph.
- **Record inside mdma-usb.** Rejected.
  - mdma-usb mounts media, runs FLAC jobs and restarts on upgrade. An RT capture in that process would die with any of it.
  - It would pull PipeWire into a package that does not need it.
  - A small process with one job keeps the RT path isolated. Moving the facts across a spool keeps §1.5 intact without coupling the two at run time.
- **Encode FLAC on the fly.** Rejected.
  - It puts an encoder next to the RT path and competes with playback for CPU.
  - A crash leaves a truncated FLAC that is harder to repair than a WAV, which is truncated to whole frames.
  - It skips the verify step that adoption already does (ADR-037, ADR-039 §5).
  - WAV parts at the DR-40X cap are the shape the card import already handles.
- **One growing file (RF64 or WAV past 4 GiB).** Rejected: it breaks the 4 GiB WAV limit and the FAT and tool compatibility, and drops the DR-40X equivalence (answer 4).
- **mdma-capture writes the recording facts itself.** Rejected: it would make a second writer of `recordings` (ADR-039 §1.5) and a second copy of the take pipeline.
- **Pad dropped frames with silence, or stop on the first drop.** Rejected. Padding hides a fault behind plausible audio. Stopping loses the rest of a live set. Counting with the first offset is honest and keeps recording.
- **Refuse to record unless the verdict is BitExact.** Rejected: a flagged recording is better than no recording of a live set. The flag is kept (`ever_not_exact`).
- **Resample or convert to a house format (e.g. 48k/24).** Rejected: it contradicts the bit-perfect policy (ADR-041) and answer 1.

## Consequences

- One more optional package and one more source socket. The gateway discovers it with no change.
- **The spool is transient storage under `/music`.** A session lives there from Start until mdma-usb proves its takes. The 2 GiB floor is shared with everything else on `/music`.
- **A capture is a single copy once adopted.** Purge is final (§9).
- **The worst loss on a power cut is about 5 s plus the ring's backlog.** A crash costs a repair at the next start, never a lost session.
- **Bit-exactness is reported, not assumed.** Until S2b proves the driver properties on hardware, a recording made while another device plays may carry `ever_not_exact`.
- Playback on the capture device resamples while a recording at another rate runs (S2c). Before S2c such a Start is refused.
- The fake input makes the whole service testable in CI with deterministic data. The production pin is the guard against shipping it.
- mdma-usb gains an adoption path that states a recording directly (no chain grouping) and a small inputs registry under `/metadata/capture/`.

## See also

- ADR-039 (USB sources and recordings): §1.5 single writer, §4 Describe, §5 storage and crash order, §6.4 parts, §8.4 Clear card, §11 bin.
- ADR-040 (console front end): the capture view-model in `recordings_view`, the S4 button.
- ADR-041 (stream rate follows the track): amended by §7.
- ADR-042 (cover store): the shared-`mdma`-files and atomic-write conventions the spool follows.
- ADR-037 (AIFF stored as FLAC): the verify-before-commit precedent adoption reuses.
- #177; johlrogge/cargo-polylith#19.
