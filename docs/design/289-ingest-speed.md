<!-- The architect's trace for #289 (2026-12-27). -->

## AIFF ingest: what takes the time, and what would make it faster

Read-only investigation of `develop` (7d836c35). I wrote no files and measured nothing on a Pi. Paths below are relative to /home/johlrogge/projects/modular-digital-music-array. "C" marks an estimate calibrated from a measurement in the repo, "G" marks a guess from the algorithm.

### Short answer

- **The code can't account for a minute.** A 69 MB, 6.5-minute 16/44.1 AIFF costs about 8–11 s of CPU on an idle Pi 5 with NVMe. That matches ADR-037's Phase 9 measurement on stage2 (8–14 s per file, `docs/adr/037-aiff-ingest-stored-as-flac.md:170`) and its predicted cost (10–15 s, line 124). The other ~50 s are spent somewhere else, and the logs today can't tell where (see "Measurement gap").
- **The worker is conservative, as Joakim suspected, but the fix is mostly built already.**
  - `ConversionConfig::default()` uses `Encoder::new()`, whose budget is always `CpuBudget::Quiet` (`components/lossless_encoder/src/lib.rs:303-305`; `projects/mdma-library/src/main.rs:157`).
  - So every library conversion runs `flac -j1`, and the source hashes and the checks run one after another, even with no music playing.
  - `mdma-usb` already sets its encoder's budget from playback (`projects/mdma-usb/src/main.rs:159`). The library already has a playback verdict, but only the identity lane uses it (`components/library_service/src/service/identity_lane.rs` `ProbedPlayback`, about lines 139–170).
  - Wiring the conversion worker's encoder to that verdict would cut the CPU part roughly in half, to about 5–6 s.

### 1. The steps, in order

Pipeline: `convert_job` (`components/library_service/src/service/conversion.rs:790-843`), then `Encoder::encode` (`lossless_encoder/src/lib.rs:354-488`), then `accept` (lib.rs:691-731), then `store_converted` (conversion.rs:857-934), then `store_extracted` (`service.rs` about 4250–4330).

Costs below are for 69 MB, 390 s of audio, 34.4 M samples. The FLAC is about 45 MB (Phase 9 ratios were 0.56–0.73). "Full" means the budget wired to playback while it is idle.

| # | Step (file:line) | Pass over | Today (Quiet, 1 thread) | Full |
|---|---|---|---|---|
| 1 | ContentHash in the worker, `classify().hash()` (conversion.rs:792-795) | AIFF, read | 0.3 s C | same |
| 2 | `settle` dedup (in memory) and ACID connect | none | ms | ms |
| 3 | `pcm_info` header (lib.rs:569) | none | ms | ms |
| 4 | `known_source`: ContentHash again (duplicate of 1), then PcmHash (lib.rs:598-606) | AIFF, read twice; PcmHash expands to i32 and hashes 138 MB | 0.3 + 0.6–1.0 s G | about 0.8 s (parallel) |
| 5 | `tag_facts` of the AIFF, lofty (lib.rs:412) | ID3 chunk | <0.1 s G | same |
| 6 | `flac -8 -j1 --keep-foreign-metadata` (lib.rs:465; flac_tool.rs:175) | AIFF read, FLAC written | 3–4.5 s C | 1.0–1.5 s C (`-j3`) |
| 7 | `tags::write_from`, lofty (lib.rs:468; tags.rs:51-57) | FLAC probably rewritten whole: pictures exceed the padding | 0.2–0.5 s G | same |
| 8 | Check 5.1, STREAMINFO (lib.rs:700) | header | ms | ms |
| 9 | Check 5.2: claxon decode, MD5 and SHA of the FLAC (lib.rs:777) | FLAC, decode | 1.4–1.8 s C | parallel |
| 10 | Check 5.3: `flac -d` rebuild, written to disk, then SHA (lib.rs:797-821) | FLAC decoded, 69 MB written and read | about 1–1.5 s G | parallel |
| 11 | SHA of the FLAC, the blob key (lib.rs:709-713) | FLAC, read | 0.2 s C | parallel |
|  | Checks 9–11 together | | 2.5–4 s C (serial) | 1.5–2.2 s C (bound by claxon) |
| 12 | Check 5.4 and pictures, lofty on both files (lib.rs:725-729) | tags | <0.2 s G | same |
| 13 | `file_facts` of the FLAC (conversion.rs:880) | header | ms | ms |
| 14 | `store_extracted`: blob rename, cover extraction and store, AudioHash v1 of the FLAC (`identity_facts_for_blob` INGEST), ACID write, identity marker | FLAC read once (AudioHash) | 0.3–0.5 s G | same |
| 15 | Self-heal: whole-library dedup scan (dedup.rs:486; documented at ms scale) | none | <0.1 s | same |
| 16 | `remove_converted_source`: ContentHash a third time (conversion.rs:943) | AIFF, read | 0.3 s C | same |
|  | **Until the status says `done`** | AIFF read 5 times, FLAC 4–5 times, rebuilt AIFF once | **about 8–11 s** | **about 5–6 s** |
| 17 | Identity lane item (spectrum/waveform). It waits until the whole ingest queue is empty (`ConversionGate`, conversion.rs:260-282; ADR-037:20), then decodes and computes the spectrum on one thread at nice 19, then sleeps as long as it worked (idle factor 1.0) | FLAC, decode | 3–6 s G, after `done` | n/a |

Where the calibration comes from:
- **Encode and checks:** ADR-039's 2026-12-03 table (`docs/adr/039-*.md:545-551`), a 2.1 GB part on stage2: encode `-j1` 87.8 s and `-j3` 29.9 s; checks serial 76.4 s and parallel 44.0 s. I scaled it by bytes and by samples to get the ranges.
- **Hash rates:** ADR-013:108 gives PcmHash of FLAC at about 36 s/GB and AudioHash (SHA) at about 4 s/GB on a Pi 5.

Every step today runs on one thread. Parallel paths exist for steps 4 and 9–11, but they only run with `CpuBudget::Full`, which the library never asks for.

### 2. Thread and priority settings today

- **One worker thread**, `ingest-worker` (conversion.rs:731-752). It calls `lower_current_thread_priority()` (`components/library_service/src/identity.rs:212-236`), which sets nice 19 and the idle IO class for that thread.
- **The `flac` child inherits both settings**, because nice and ioprio are per thread and copied on fork. It dies with the library (`PR_SET_PDEATHSIG`, flac_tool.rs:273-286).
- **The runit script sets no priority.** `void-packages/srcpkgs/mdma-library/files/mdma-library/run` is a plain `chpst -u mdma`, with no `nice` or `chpst -n`.
- **The idle IO class does nothing on NVMe.** The scheduler there is `none` (identity.rs:207-210).
- **The encoder is a child process**, `flac -8 -j<N> --keep-foreign-metadata` (flac_tool.rs:103-108, 175-186), with no `--verify` (ADR-037:85). libFLAC 1.5 is multithreaded with `-j`, and the package requires `flac>=1.5` (ADR-039:209). The library always passes `-j1`.
- **nice 19 is not the bottleneck on an idle node.** With nothing competing, nice 19 costs nothing. What costs time is the single thread.

### 3. What's safe to make faster, and what each saves

1. **Full speed while no music plays, quiet while it does. Recommended.**
   - Saves about 4–5 s per track (8–11 s down to 5–6 s).
   - Nothing new to invent: the `CpuBudget` probe exists (lib.rs:239-313), `Verdict::budget()` exists (`components/playback_probe/src/lib.rs:53-60`), and the library already has a verdict that also counts a recording capture session.
   - Paused counts as idle, a preview counts as playing, and an unreachable playback service counts as playing.
   - The budget is asked twice per file: before `flac` starts and before the checks. A `-j3` encode that has already started runs to its end if music starts meanwhile. For a track that is about 1.5 s; for a 2 GB WAV in the inbox it is about 30 s. ADR-039 §5.7 already accepts that for imports.
2. **Fewer passes.**
   - Drop the duplicate ContentHash: after `settle`, the worker would compute only the PcmHash and call `Encoder::encode_known` (lib.rs:378-399) with the hash it already has. Saves about 0.3 s.
   - Hashing while encoding isn't possible: `flac` reads the file itself, and flac 1.5 refuses `--keep-foreign-metadata` with stdout (lib.rs:804-806). The claxon decode can't also hash the file either (lib.rs:112-113).
   - The re-hash before removing the source (step 16) is a safety check: keep it.
   - The AudioHash of step 14 could come out of check 11: about 0.2 s, not worth it.
   - All told, under 1 s. Only worth doing if the phase log shows it matters.
3. **Parallel files.** Little gain on top of item 1: once the encode and the checks use 3 cores, only the sequential parts (about 1.5 s) gain. It breaks invariants that today hold only because there is one worker:
   - `Queue.current` is a single path, and the identity lane's gate depends on that (conversion.rs:221, 254-257).
   - `settle` checks and then stores, so two copies of the same file running at once would both be stored.
   - Each job needs twice its size free in staging (lib.rs:436-448).

   Not recommended.
4. **Multithreaded encode.** This is item 1 (`-j3`). Encode goes from 3–4.5 s to 1–1.5 s.
5. **A lower compression level.** `-5` instead of `-8` would save about 2 s with `-j1`, or about 0.7 s with `-j3` (G). It costs about 1–2 % more space (G). `-8` is ADR-037 decision 2, so this is Joakim's call; not worth it once item 1 is in.
6. **Skipping or merging the verify.** `--verify` is already gone (ADR-037:85). Checks 5.2 and 5.3 are what "verified lossless" means. 5.2 is the independent decoder (claxon) and 5.3 is the byte-for-byte rebuild. Dropping either would re-open decision 5 without a new fact. With a full budget they already run in parallel (lib.rs:714-722), so merging them gains nothing more.

### Where the minute probably goes (to confirm, in order)

1. **The upload is counted.** ADR-046:14 estimates uploads at 2–5 MB/s. 69 MB is then 14–35 s before the worker even starts. Wifi in the Argon case is a known weak point (#69, runbook:46).
2. **A retry.** Any environment error, or "the file changed while it was converted" (conversion.rs:871), for example a file that was still being written, requeues the job with a 30 s first delay (conversion.rs:97). 30 s plus two runs of 8–11 s is about a minute. The log would show WARN "Conversion failed; it will be tried again", and the status would say `retrying`.
3. **Queueing.** In a batch, each file waits for the ones before it. The CLI prints only the end, so the time looks per file.
4. **Waiting for the waveform.** If the tester counted until the waveform appeared, that waits for the whole queue to empty, then 3–6 s per item plus the lane's sleep.
5. **Competition at nice 19.** Music playing (nice 19 still gets a free core, but memory bandwidth and heat are shared, ADR-039:209), throttling in the Argon case, or a slow cpufreq governor (`ignore_nice_load`).
6. **Slower storage on the tester's node** (SD or USB rather than NVMe).

**Measurement gap.** The worker logs nothing when a job starts; it logs only when it ends (conversion.rs:759-785). It calls `encode` with `NoObserver`, so phase times are never logged. From the logs alone, upload, queue wait, retry and work time can't be told apart. `take_store` already times the same phases (`PhaseClock`, `components/take_store/src/lib.rs:140-205`).

### 4. Risks

- **Audio dropouts.**
  - Nothing in the code uses `SCHED_FIFO`. Playback is protected by nice 19, `Quiet` while a deck plays, and Full leaving one core free (lib.rs:250-260).
  - ADR-039:209 notes that nice alone doesn't protect playback: memory bandwidth, cache and heat are shared.
  - `mdma-usb` already runs this exact policy with 2 GB parts, so the library path adds no new kind of risk.
  - Check for xruns while a deck plays and a file converts.
- **Probe cost when playback is down.** Each ask then costs about 2 s (playback_probe lib.rs:31-33), twice per file, and the answer is still `Quiet`: about +4 s per file on a node without the playback service.
- **NVMe and wifi (#69).** I/O per file is about 600 MB of reads, mostly from the page cache, and 160 MB of writes. At Gen1 (about 250 MB/s) that is under 1 s. Item 1 adds CPU, not I/O. Uploading over wifi while the NVMe is busy is the pattern behind #69. Provisioning's `pciex1_gen=1` covers it (#69 done), and the hardware cause continues in #255. Check that the tester's node was provisioned with that setting.
- **Memory.** `flac -j3` and claxon stream, so memory is small. Staging needs twice the file size per job (lib.rs:436).
- **ADRs.**
  - Item 1 keeps ADR-037 decision 7 (nice 19, idle IO, background) and follows ADR-039 §5.7.
  - ADR-051 §3 (Proposed) already says reconvert's encoder takes its budget from the same probe.
  - Changing `-8` touches ADR-037 decision 2. Dropping a check touches decision 5.
- **Thermals.** Sustained use of three cores in the Argon case may throttle. Read `vcgencmd get_throttled` during the measurement.

### 5. How to measure on mdma-stage2.local

- **Test files.** Real audio is needed; there is no copyrighted audio in the repo, and synthetic tones or noise compress unlike music. Use:
  - three AIFFs Joakim owns that are not in stage2's library: 16/44.1, about 6.5 min, with ID3 and an embedded cover;
  - one Beatport file (PNG cover);
  - one 24-bit file.

  A blob rebuilt with `flac -d --keep-foreign-metadata` won't do: it would be found as a duplicate and never encoded.
- **Path.** The product's own path: `mdma upload --node mdma-stage2.local <file>` through `devops` (run `hostname` first), then the console upload. Time the upload and the ingest separately, from the CLI output and from the timestamps in the library log.
- **Runs.** Once idle and once with a deck playing; with brief B in, this tests both budgets. Record:
  - the phase lines (brief A);
  - `vcgencmd measure_temp` and `get_throttled`;
  - the cpufreq governor;
  - xruns during the playing run (the `test` agent).
- **Batch.** A batch of 5, to see the queue wait and when the waveforms appear.
- **From the tester.** Ask for the storage type, how the ingest was started (console, CLI, SMB), whether music was playing, whether the status said `retrying`, and the library log around the ingest.

---

### Design

**1. In terms of the code that exists**

- **"Is music audible?"** `playback_probe` owns the question. The library's answer, including the capture spool, is `ProbedPlayback` behind `PlaybackVerdicts` in `identity_lane.rs`. It becomes the single verdict the library has: `IdentityLaneConfig` already holds it as `Arc<dyn PlaybackVerdicts>`, and the conversion encoder is given the same Arc in `LibraryService::new_with_conversion`, as `encoder.with_budget(move || verdicts.verdict().budget())`. There is no second probe and no new trait. Tests use the existing `FixedVerdict`, in memory.
- **Phase timings.** `lossless_encoder` gets a public observer that records phase durations and the budget: `take_store`'s `PhaseClock`, moved, so one component owns phase timing. `take_store` and the library both use it. The library logs one INFO line per job: queue wait, total, each phase, and the budget at each of the two points. It also logs a line when a job starts.
- **The seams.** `CpuBudget` already makes the illegal mixes unrepresentable (`Quiet` or `Full { threads: NonZeroUsize }`). The outside world sits behind `PlaybackVerdicts` (the verdict) and the `flac` binary (`FlacTool::at` plus the testing scripts).

**2. Fit with the vision.** Ingest gets faster when the node is free, and playback keeps priority. Nothing pulls away from the vision.

**3. Recommendation.** Measure first, then speed up: briefs A and B. Leave out parallel files, a lower compression level and changes to the checks; that is deliberate. Brief C (one ContentHash pass fewer) only if A's numbers ask for it.

**4. Briefs** (they can be built at the same time; the contract is the existing `EncodeObserver::budget(BudgetPoint, CpuBudget)` and `Encoder::with_budget`)

- **A. "Ingest phase log"** (lossless_encoder, take_store, library_service/conversion.rs).
  - Move `PhaseClock` into `lossless_encoder` as a public phase recorder; `take_store` uses it unchanged in behaviour.
  - `convert_job` calls `encode_observed` with it. Log one line when a job starts, with its queue wait (enqueue time kept on `Job`), and one line per encode with the phases and the budget.
  - Tests: the recorder's ordering and parallel phases, in memory; the worker logs a line, through the existing fake `flac` script.
  - Verify: one ingest on stage2 shows the lines.
- **B. "Ingest at full speed when idle"** (library_service constructor, `ConversionConfig`).
  - Give the encoder the lane's verdict Arc.
  - Tests: with `FixedVerdict::Idle` the encode gets `Full` (`-jN`, checks in parallel), seen by the observer or by the args the fake `flac` script receives; with `Playing` or `Unreachable` it gets `Quiet`.
  - Verify on stage2: the phase lines show `Full` when idle and `Quiet` while a deck plays; no xruns.
  - Ruled out: asking the budget in the middle of a run; more than one job at a time.

**5. Decision record text** (an amendment to ADR-037, cheap to undo, but it changes decision 7's practice)

> Amendment, 2026-12-27: the ingest worker's encoder takes its CpuBudget from the playback verdict. Decision 7 keeps nice 19 and the idle IO class. As in ADR-039 §5.7 and ADR-051 §3, the encoder asks the library's one playback verdict (any deck playing, a preview included, a capture recording, or no answer: Quiet, `flac -j1`, hashes and checks in turn; otherwise Full, `-j(cores−1)`, in parallel). It asks before `flac` starts and before the checks start, never during a run. One job at a time stays. Measured on stage2: <before/after from brief A>.

**6. What only the user can decide**

- **Full speed when idle for ingest.** Is it wanted, given that a `-j3` encode that has started continues for about 1.5 s per track after music starts? `mdma-usb` already does this.
- **Paused counts as idle.** A DJ paused between tracks gets full-speed ingest. This is already decided in `playback_probe`; confirm it suits ingest too.
- **What to ask the beta tester.** It is the deciding evidence for the other ~50 s.
- **`-8` versus a lower level** (ADR-037 decision 2), if the encode still dominates after B.

---

### As built (briefs A and B, feature/ingest-speed)

- **One phase recorder.** `lossless_encoder::PhaseRecorder` (`components/lossless_encoder/src/phase_recorder.rs`) is take_store's `PhaseClock`, moved: it times each phase on a `retry::Clock`, overlapping phases each from their own start, and keeps the budget at both points (`budget_at(BudgetPoint)`). take_store maps its phases to `PhaseTiming` with the bytes as before (`timings_of`); its tests are unchanged in what they check. `CpuBudget` displays as `quiet -j1` or `full -j<n>`.
- **The worker's notes.** `convert_job` calls `encode_observed` with a recorder on the wall clock. The worker notes a `WorkerNote` (`conversion.rs`), logged as one INFO line each:
  - `Ingest job started file=… queued_ms=… attempt=…`: the wait since the job was queued (`Job.queued_at`, set by `Job::new`; retry waits included), and which try;
  - `Ingest encode file=… outcome=verified|refused|environment error encode_budget=… checks_budget=… phases=read_source=…ms hash_source=…ms …`, also for a refusal (the phases it got to, `not asked` for a budget never asked);
  - `encode_budget_ms=… checks_budget_ms=…` on the encode line: what each ask for the budget took. The asks are in no phase (the observer's `asking` comes just before each, `PhaseRecorder::budget_took` times it). An unreachable playback service costs about 2 s per ask, about 4 s per file, and the ingest is then Quiet anyway; these fields show it (reviewer's finding);
  - the existing end lines gained `took_ms`, the job's time from start to end.
  Tests see the notes through a test hook rather than a captured subscriber: tracing's per-callsite interest cache made a captured `with_default` subscriber miss lines when other tests' worker threads hit the same callsites (it failed 2 runs in 7).
- **The budget.** `LibraryService` gives the conversion encoder the identity lane's `Arc<dyn PlaybackVerdicts>` (`ConversionConfig::paced_by`, from `IdentityLaneConfig::verdicts`). The mapping is the library's own, `ingest_budget` in `conversion.rs` (Joakim, Ludwig 1472): Idle is `CpuBudget::full()` (cores−1), Playing is Full with at most 2 threads, Unreachable is Quiet. `Verdict::budget` is unchanged (mdma-usb keeps quiet while playing). Asked by the encoder at its two points only; one job at a time.
- **Departures from the design.** Playing gets `-j2`, not Quiet (Ludwig 1472). The worker's tests run with the lane's `FixedVerdict::Idle`, so every conversion test now encodes with a full budget.

## Measured on stage2 (2026-12-27, develop b026bad8, idle)

Five altered copies of stage2's own AIFF-sourced tracks (16/44.1, 382–415 s, 70–75 MB), ingested through the node's own `mdma upload` on the Pi (loopback; this machine's `mdma` can't resolve `.local`). Every job: budget `full -j3` at both points, the asks 0 ms, verified on the first attempt. Phases in ms:

| file | queue wait | hash_source | encode | pcm_hash_flac | rebuild | hash_rebuilt | hash_flac | took |
|---|---|---|---|---|---|---|---|---|
| single | 2 | 820 | 1304 | 2080 | 796 | 311 | 226 | 5256 |
| batch 1 | 2 | 857 | 1544 | 2118 | 855 | 322 | 212 | 5561 |
| batch 2 | 4894 | 827 | 1318 | 2089 | 788 | 309 | 192 | 5188 |
| batch 3 | 9423 | 804 | 1329 | 2030 | 844 | 301 | 190 | 5100 |
| batch 4 | 13820 | 818 | 1342 | 2065 | 883 | 308 | 205 | 5201 |

About 5.1–5.6 s per track, as expected (the design's 8–11 s before was an estimate, not a measurement on this branch). The largest part is the claxon check's PcmHash of the FLAC (about 2.1 s). 48.8–56 °C, `get_throttled=0x0`, schedutil at 2.4 GHz. Not measured: the run while playing (`-j2`, xruns), which needs Joakim to start playback, and an upload over wifi. The test tracks were moved to the bin and purged; the library is back to 969 tracks.

## Measured while playing (2026-12-27, stage2, Joakim approved starting playback, Ludwig 1475)

Budget `full -j2` at both points on every file, asks 0 ms, verified on the first attempt. Three altered copies (89–108 MB):

| file | queue wait | hash_source | encode | pcm_hash_flac | rebuild | took |
|---|---|---|---|---|---|---|
| 101 MB, alone | 2 | 1183 | 2815 | 2997 | 1113 | 8328 |
| 108 MB, pair | 2 | 1286 | 2882 | 3105 | 1107 | 8686 |
| 89 MB, pair | 7866 | 1020 | 2473 | 2604 | 1021 | 7326 |

Per MB about 1.3–1.4× the idle `-j3` time; 49–55 °C, never throttled. **The dropout check is not valid:** stage2's iFi DAC was absent, so the player ran on the Silent output and no PipeWire stream existed (and `pw-top`/`wpctl` aren't readable as admin). Decoding ran, nothing in the logs, but an xrun test needs the DAC connected and PipeWire's counters readable (as `_pipewire` or with sudo). The player was put back paused on the same track at 2:40, queue unchanged; the test tracks were purged.

## Dropout test with the DAC (2026-12-27, stage2, Ludwig 1476)

Real output to the iFi DAC (sink S32LE 44.1 kHz, quantum 512 ≈ 11.6 ms; the `mdma-audio` stream running while muted, so the test is valid). PipeWire's ERR (xrun) counter read every second with `sudo -u _pipewire pw-top -b`:

| phase | samples | ERR sink / stream | stream max wait / busy (µs) |
|---|---|---|---|
| baseline, no ingest | 59 | 0 / 0 | 13.8 / 18.5 |
| one ingest | 44 | 0 / 0 | 14.4 / 17.0 |
| two at once | 59 | 0 / 0 | 31.9 / 27.4 |

No xrun, underrun or warning in the audio and playback logs. Ingest at `full -j2`, asks 0 ms: 61 MB alone 4953 ms; 84 and 87 MB as a pair 7144 and 7181 ms (the second waited 6341 ms). 50–55 °C, never throttled. It can't see a glitch inside our own ring buffer if PipeWire's callback still got data; nothing suggests one.

Found on the way: the audio service had switched to the silent output when the DAC went away, and stayed there when it came back, until `mdma playback set-output` forced a retry (#291).
