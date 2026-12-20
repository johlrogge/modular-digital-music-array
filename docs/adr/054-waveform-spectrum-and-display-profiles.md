# ADR-054: Waveforms in the MDMA UI: a fine spectrum per track and per-node display profiles

## Status

Proposed, 2026-12-08. Points marked **Decided** are Joakim's (2026-12-08); the rest is the architect's proposal. ADR-053 (tolerant fact readers) is assumed for §4.2, with a fallback.

Amended 2026-12-16 (Joakim): W1a–W4, W2 (built-ins only), W6 and W7 are accepted as slice 1 of ADR-067 (the beat grid editor), with the full spectrum and no 3-band stopgap. W5 (profile facts, Settings → Waveforms) is deferred. In W4 the `TrackInfo` field is named `audio_hash`, not `audio` (§4.6): `TrackInfo.audio: AudioProperties` already exists.

- **Supersedes these parts of ADR-036,** none of them implemented: §2 (the `.wfm` store), §4.2 (the waveform step), §6.1–6.2 (IPC `Waveform` and `GET /api/tracks/:hash/waveform`) and its "Future: mixer-matched band profiles" section.
- **Keeps** ADR-036 §1 and its 2026-12-06 amendment: the envelope (`components/waveform::EnvelopeBuilder`: 150/s, peak, low/mid/high at 200 Hz / 2.5 kHz, rms), `mdma-waveform-envelope` v1 (`mdma waveform analyse`) and ADR-045's export-time envelope. **Decided: the CDJ/rekordbox export keeps exactly this.**
- **Needs first:** ADR-036 §7 (no invented sample rate; `audio_decoder/src/lib.rs` still has `unwrap_or(44100)`) and the identity worker lane of ADR-013 (amendment 2026-12-07 §1).
- **Related:** ADR-010 (AudioHash), ADR-035 and ADR-053 (service facts), ADR-040 (Rust view models), ADR-042 (cover store pattern), ADR-049 (console host), ADR-051 (reconvert on the same lane).

## Context

- **What Joakim wants (Decided):** waveforms in the console first, later in the TUI and as the scrolling waveform of the beatgrid editor; coloured like a mixer's EQ, 3 or 4 bands with custom crossovers and filter curves, modelled on real mixers.
- **The envelope can't do this:** three fixed bands with 2nd-order Butterworth edges at 200 Hz and 2.5 kHz.
- **Option 2 (Decided):** once per track, compute a fine spectrum (about 24–32 narrow bands, as energy, at waveform time resolution). A display **profile** is a weighting table that maps the narrow bands onto 3 or 4 display bands, so switching profiles is instant and nothing is recomputed. **Profiles are per node (Decided).**
- **What exists:** the console serves per-track data from IPC and reads cover files from `/music/covers` itself (ADR-042), only the library removes files; domain logic lives in Rust view models (ADR-040); per-device preferences live in `localStorage`; there is no node-wide settings store; no FFT crate is in the workspace.

## Decision

### 1. The spectrum

1. **Band layout: 28 ISO third-octave bands, 31.5 Hz to 16 kHz.** Centres `fc(n) = 1000 · 10^(n/10)` for n = −15..=12, labelled with the ISO nominal values; edges `fc · 10^(±1/20)`. The outer bands are open (band 0 = everything below 35.5 Hz, band 27 = everything above 14.1 kHz), so the bands add up to roughly the whole signal. The table is a `const` in `components/waveform::spectrum`, fixed by the format version. A band at or above `0.45 · rate` is zero, a straddling one is capped like the envelope's filters; the layout never depends on the rate.
2. **Filter design: a biquad bank, not an STFT.**
   - **Band-pass design (as built, 2026-12-16).** Two identical cookbook band-passes in series would not be Butterworth, so each inner band is designed from the 2nd-order Butterworth low-pass prototype by the low-pass to band-pass transform at the pre-warped edges. That gives two pole pairs; each pair is one RBJ band-pass section (its own frequency and Q), and the product is scaled to 0 dB at the centre. The -3 dB points sit on the band edges. The open bands are 4th-order Butterworth low-pass (band 0, at its upper edge) and high-pass (band 27, at its lower edge), two RBJ sections each. Everything runs in f64 (`filter.rs`), on the mid (§1.3): one channel is filtered.
   - **Why not an STFT:** third-octave resolution in the bass needs a ~93 ms window, which smears a kick over ~14 columns; the beatgrid editor needs transients. A bank is constant-Q, reuses existing code, and adds no FFT dependency.
   - **Group delay is compensated** (as built): each band plane is shifted earlier by `round(group_delay · 150)` entries. The delay is analytic: an inner band of width `bw = high_edge − low_edge` has `√2 / (π · bw)` (63 Hz: about 31 ms, not the 20 ms first estimated); band 0 (low-pass at its upper edge `fh`) has `1 / (sin(π/8) · 2π · fh)`; band 27 has none. The result is pinned as the format constant `SHIFT_ENTRIES` (version 1), indexed by band: `[2, 7, 6, 5, 4, 3, 2, 2, 1, 1, 1, 1, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]`; a test holds the formula and the table together.
   - **Run-out.** The shift needs what the filters output after the last frame, so the bank is run on through silence: the last real window is closed first (its energy is the mean over the frames it has, not diluted by silence), then silence runs to the end of that window (the ringing there belongs to no entry), then for as many windows as the largest shift (7). An abruptly ending tone therefore shows its ring-down in the last entries (the filter's decay, shifted earlier) instead of a hole of silence.
   - **CPU, decided by measurement: v1 ships the multirate bank.** The gate was that v1 ships it unless the plain bank takes ≤ 2 s per 6-minute 44.1 kHz track on a Pi 5. Measured 2026-12-17 on stage2 (Pi 5, 16 GB, idle, load 0.00, 2.4 GHz, 48–50 °C, no throttling) with `spectrum_timing 9` (9 alternating runs per bank, 6-minute 44.1 kHz stereo pink noise, 54000 entries): plain min 8.31 s, median 8.32 s; multirate min 3.55 s, median 3.56 s; plain / multirate 2.34. The plain bank is 4× over the threshold. The public builder uses the `V1_BANK` constant (multirate); the plain bank is kept as the test oracle and for the timing (`cargo run --example spectrum_timing`, cross-built with `just spectrum-timing-cross`), and a version 1 file always comes from one bank. That measurement filtered both channels of a stereo track and stays here as history. The bank now filters one channel (the mid, §1.3), and it was measured again 2026-12-17 on stage2 (Pi 5, idle, load 0.00, 2.4 GHz, 44–50 °C, no throttling) with `spectrum_timing 9` (same noise, 54000 entries): plain min 3.34 s, median 3.34 s; multirate min 1.60 s, median 1.60 s; plain / multirate 2.08. The plain bank is still over the 2 s threshold, so the decision stands.
   - **Multirate bank (as built).** Stage `k` (k = 0..=4) runs at `fs_k = fs / 2^k`. A band goes to the stage of its octave: bands 22–27 (5 kHz and up, and every high-pass) at stage 0, 19–21 at 1, 16–18 at 2, 13–15 at 3, 0–12 (500 Hz and below) at 4. The rule is lowered to a faster stage when needed so that a band's top frequency is at most `0.2 · fs_k`, which keeps the bilinear warping small. Between stages an anti-alias filter (4th-order Butterworth low-pass at `0.2 · fs_k`) runs on every sample, and every second sample goes on to the next stage. A decimated sample counts in the window of the input frame it is taken from. The anti-alias filters' delay (about 31 input frames in all, under 1 ms: about 0.1 entry at 44.1 kHz, 0.15 at 32 kHz) is not compensated.
   - **Parity criterion (as built).** The multirate bank must match the plain bank within 1 dB for every band within 20 dB of the loudest (steady sines at every band centre at 44.1, 48 and 96 kHz; pink noise). Bands further down are leakage and differ because the bilinear transform warps a skirt differently at each rate (measured 1.2 dB at 25 dB down). The total energy over all bands must also agree within 0.2 dB (tested; measured worst 0.15 dB, a 100 Hz sine at 96 kHz, 0.12 dB at 44.1 kHz). An estimate of 0.04 dB from "under 1 % of the energy per omitted band" turned out too optimistic: the near neighbours at 10 to 20 dB down differ by a few tenths of a dB each.
3. **Values per entry (29 bytes):**
   - **The spectrum describes the mid**, the mono mean `(L+R)/2` (the mean over all channels of each frame, `waveform::mid`, the same function the envelope uses; a frame whose mid is not finite is silence, in the envelope and the spectrum), like CDJs and rekordbox. Stereo is not stored; if it is ever wanted it is recomputed from the audio. Antiphase channels cancel. Decided 2026-12-17, before any node wrote a file, so version 1 and its layout are unchanged.
   - `peak`: the largest `|mid|` in the window, `round(clamp(peak, 0, 1) · 255)` (the waveform's height); the envelope's peak;
   - `band[0..28]`: the band's energy (mean of `y²` of the filtered mid over the window; 0 dB = a full-scale square), `code = clamp(round(2 · 10·log10(ms)) + 255, 0, 255)`, so `dB = (code − 255) / 2`: 0.5 dB steps from −127 to 0 dBFS, code 0 = silence.
   - No RMS plane: the total energy is the sum of the bands.
4. **Time resolution: 150 entries a second,** with the envelope's windows and counts (`ceil(frames·150/rate)`), so the editor lines up with the envelope and cdj-media. No stored pyramid: coarser levels are made per tile request (§4.6). "Cached" means the decoded level 0 of the last 4 spectra in the console's memory (checked against the file's identity on every request) plus HTTP `immutable`; levels are not memoised server-side.

### 2. Storage

1. **A file per track, not facts:** about 1.6 MB per track (25× ADR-035's 64 KiB cap). Path `<music_dir>/spectra/v1/<audiohash hex>.mdsp`, keyed by AudioHash (a retag keeps the file; a re-encode or ADR-051 reconvert makes a new key, computed once on that ingest item).
2. **Format** (little-endian): magic `MDSP`, version `1`, band count `28`, entry size `29`, reserved, entries per second `150`, reserved, sample rate (u32), entry count `L` (u32), frames (u64, after gapless trim), then `29·L` bytes entry-major (`peak, band[0..28]`). Entry-major because a time range is one contiguous read and the browser weights all bands of a column together. The file must be exactly `28 + 29·L` bytes, `L` must be `ceil(frames·150/rate)`, and the reserved bytes must be 0; a reader rejects any mismatch and treats the file as absent. Tiles (§4.6) come from `Spectrum::tile(level, tile)`. Written as `.tmp` then renamed.
3. **Computed on the identity worker's lane** (ADR-013 amendment §1, shared with ADR-051): every ingest item computes the spectrum after its identity facts when the track has an AudioHash and the file is absent or invalid; nice 19, idle IO, `drop_page_cache`, one thread, the duty-cycle sleep that follows the playback probe (3× while a deck plays, 1× when idle), waiting while the conversion worker holds a job. The decoder is `audio_decoder::AudioSource` (playback's own, with gapless trim), so time zero matches cues and grids. It writes a file, not facts, so it needs no `retire_gate`.
4. **Backfill: explicit, not part of `dedup --deep`.** `IdentityBackfillScope.include_spectrum` (`serde(default)`), CLI `mdma library identity backfill --spectrum`; a run plans tracks whose current-version file is absent or invalid, so running it again resumes. **Settings → Waveforms has "Compute missing waveforms"**, which starts the same run and shows its progress. Nothing library-wide runs at startup (ADR-012).
   **As built (W3, 2026-12-17):**
   - **Planning.** A track is planned when it lacks a requested identity fact or when the AudioHash `IndexedTrackInfo::audio_hash()` names has no valid file (`SpectrumStore::check`, a header check, no decode). That accessor is the one rule for which hash keys a track's spectrum, for the backfill and the console alike. Audio is planned once; a track with no AudioHash gets one in the same item, then its spectrum under it. One item computes whatever is missing, identity facts first.
   - **Room.** A run that has spectra to compute is refused with `ProtocolError::InsufficientSpace` (the console answers 507) unless the disk has what they will take plus a 2 GB reserve. The estimate is the track's known duration × 4350 B/s (150 entries × 29 bytes), or 1.6 MB for a track of unknown length. A run with nothing to compute asks nothing of the disk.
   - **Ingest items and a full disk.** An ingest item asks the disk as a run's plan does (estimate plus the 2 GB reserve). When there is not enough room, the item computes its identity facts and gives up only its spectrum (logged); it is not retried by itself. A later `identity backfill --spectrum` plans it again. A run is refused as a whole instead, because its items are spectrum-only work the user asked for.
   - **A full disk** (`ENOSPC`, `EDQUOT`) on the write stops the run: it ends in the new status `Failed`, never `Done`, and the next run resumes. A CLI that predates `Failed` cannot decode that status (it reports lost contact); `IdentityBackfillStatus::Unknown` (`serde(other)`) lets the clients of this release survive the next state added.
5. **Invalidation and GC:** any change to bands, filters, compensation, quantisation, rate or layout is a new version (`spectra/v2/`, header 2); readers read only their own version. A missing spectrum never gates anything; the console then draws no waveform. **The sweep** runs at the end of every identity run (finished, cancelled or failed), the same path whatever the scope:
   - it removes the spectrum files no indexed track carries and the stale `.tmp` files of writes, each only when older than a **10-minute grace** (the listing's modified time; a time the disk does not give counts as young), so a write in flight or a track not yet indexed loses nothing;
   - "carries" is wider than the key rule: any AudioHash any indexed track holds, retired and binned tracks included, keeps its file;
   - it **fails closed** like the cover sweep: the index is brought up to date first, and if that fails nothing is removed and the log says "index not current; nothing swept";
   - the counts removed are in the log line that ends the run.

### 3. The profile model

1. **A profile** has an `id` (slug), a `name`, a `normalise` (`partition` or `independent`) and 2–4 display bands. (A `style` of `layered` or `blended` was part of the profile until 2026-12-19; `blended` was removed, §5, and with one style left the field went.) Each band has a `name`, a `colour` (`#rrggbb`), a `curve` (`gain`, `exponent` and `overview_gain`, §5 and the calibration) and **one shape**:

   | Shape | Parameters | Power response |
   |---|---|---|
   | `low_pass` | `corner_hz`, `slope` | low band of a partition, or a shelf's kill |
   | `high_pass` | `corner_hz`, `slope` | high band, or a shelf's kill |
   | `band_pass` | `low_hz`, `high_hz`, `slope` | `high_pass(low) · low_pass(high)` |
   | `bell` | `centre_hz`, `q` | `1 / (1 + q²(f/fc − fc/f)²)`, 1 at the centre |

   `slope` is a closed enum: `bw6`, `bw12`, `bw18`, `bw24` (Butterworth) and `lr12`, `lr24` (Linkwitz–Riley, −6 dB at the corner). No shelf shape: a shelf's region is modelled by its kill filter at the turning point. Bells model EQs whose mids are bells (the Xone:92).
2. **Weights** are computed in Rust in a new pure component, `components/waveform_profile`: `w[d][b]` = the mean of `|H_d(f)|²` over 16 log-spaced points inside narrow band b. `partition` divides each narrow band's weights by their sum over the display bands (energy shared out, total kept); `independent` keeps the raw responses (overlapping bells overlap as on the mixer). The component also validates profiles (ascending frequencies, 20 Hz–20 kHz, 0.1 ≤ q ≤ 10, 2–4 bands, unique ids). **Profiles are stored as definitions, never as weights.**
3. **Ready-made profiles** (built in, read-only, copyable). Sources: Allen & Heath and Pioneer DJ user guides and spec sheets (2026-12-08 research). Where a manual gives no crossover or slope, the edges are inferred and marked.

   | id | Name | Bands | Source and notes |
   |---|---|---|---|
   | `cdj-3` | 3-band (CDJ-like) | `low_pass 300 bw6`, `band_pass 180–1800 lr12`, `high_pass 10000 bw6`; `independent` | Fitted to rekordbox's own PWV7 3-band data (calibration 2026-12-19 below). **The default active profile.** |
   | `xone-92` | Xone:92 4-band | LO `low_pass 265 bw12`, LM `band_pass 265–760 bw12`, HM `band_pass 760–2100 bw12`, HI `high_pass 2100 bw12`; `partition` | A&H: LO shelf 220 Hz, LM bell 320 Hz, HM bell 1.8 kHz, HI shelf 2.4 kHz; LO/HI +6/−∞ (12 dB/oct kill), mids +6/−30. Edges = geometric midpoints (inferred). Mk1, Mk2, LE identical. |
   | `xone-92-eq` | Xone:92 EQ (bells) | LO `low_pass 220 bw12`, LM `bell 320 q=Q_LM`, HM `bell 1800 q=Q_HM`, HI `high_pass 2400 bw12`; `independent` | The EQ itself. **Q not published**: placeholder about 0.7 (the cut's wide Q), to be measured or tuned by eye. |
   | `xone-24` | Xone:24 / 24C 3-band | `low_pass 500 lr24`, `band_pass 500–3500 lr24`, `high_pass 3500 lr24`; `partition` | A&H: isolator, LF < 500 Hz, MF 1.1 kHz, HF > 3.5 kHz, +6/total kill (−75 dB). Slope not stated; 24 dB/oct from A&H's DB-series isolator (inferred). |
   | `xone-24-4` | Xone:24 4-colour | 500 / 1100 / 3500 Hz, `lr24`; `partition` | The 24's split with the mid divided at its stated 1.1 kHz (inferred). |
   | `xone-23` | Xone:23 / 23C (assumed = Xone:24) | as `xone-24` | **Joakim: assume the 23 matches the 24.** A&H publishes no 23/23C/22 frequencies; the 23C guide says "3-band kill-type isolator". Across Xone isolators the mid is consistently 1.0–1.2 kHz and the high 3.5–3.8 kHz; the low varies (120–500 Hz), so the low split is the least certain. |
   | `xone-px5` | Xone:PX5 3-band | `low_pass 400 lr24`, `band_pass 400–3500 lr24`, `high_pass 3500 lr24`; `partition` | A&H: isolator, LF 400 Hz, MF 1.2 kHz, HF 3.5 kHz, total kill (−75 dB). |
   | `pioneer-classic` | Pioneer DJM-900NXS / 2000 / 2000NXS 3-band | `low_pass 250 lr24`, `band_pass 250–3500 lr24`, `high_pass 3500 lr24`; `partition` | Pioneer publishes only reference points (LOW 70 Hz, MID 1 kHz, HI 13 kHz, −26/+6 EQ; isolator −∞/+6 per press). Edges = geometric means (inferred). The 900NXS2 and A9 ("redesigned EQ curve", reference points outside the bands) use this too until measured. |
   | `pioneer-v10` | Pioneer DJM-V10 4-band | LOW `low_pass 250 lr24`, LOW MID `band_pass 250–700 lr24`, HI MID `band_pass 700–2000 lr24`, HI `high_pass 2000 lr24`; `partition` | Pioneer: HI −∞/+6 (2 kHz), HI MID −26/+6 (1.2 kHz), LOW MID −26/+6 (400 Hz), LOW −∞/+6 (200 Hz). Edges inferred (700 Hz ≈ √(400·1200)). |

   On file, not shipped in v1: Xone:96 (LO 180, LO MID 350, HI MID 1.1k, HI 3k), Xone:43 isolator (310 Hz / 1 kHz / 3.8 kHz), Xone:3D isolator (120 Hz / 1.2 kHz / 10 kHz), Xone:62 and Xone:32 (asymmetric EQs, not isolators).
   **As built (W2, 2026-12-17):**
   - **Colours.** The ADR gave none. `cdj-3` uses the rekordbox/CDJ look: blue low (`#286ff0`), amber mid (`#f2a91c`), white high (`#f5f5f5`). The other eight use red `#e53935` (low), orange `#fb8c00` (low mid), green `#43a047` (mid, or high mid) and blue `#1e88e5` (high).
   - **Style.** All nine are `layered` (`cdj-3` was `blended` until 2026-12-19, below).
   - **2026-12-19:** `cdj-3` changed to `layered`, `lr24`, `partition` after Joakim compared it with rekordbox (unblended bands with cutoffs); the blended bw12 version leaked the kick into the mid and looked too orange. Edges stay unmeasured until cdj-media#13.
   - **Superseded the same day (2026-12-19, calibration below):** `cdj-3` is `independent`, `low_pass 300 bw6`, `band_pass 180–1800 lr12`, `high_pass 10000 bw6`, with edges fitted to rekordbox's PWV7. The `lr24` / `partition` / "edges unmeasured" of the line above no longer holds.
   - **Sampling.** The open outer bands (0 and 27) are sampled over the same third-octave width around their centre as the inner ones (`Band::nominal_span_hz`, `fc · 10^(±1/20)`).
   - **"Ascending"** (§3.2) means: a band-pass's low is strictly below its high, and each band starts at or above the previous band's start and ends at or above its end, so bands may overlap (rekordbox's do, as `cdj-3`). For this a low pass covers 20 Hz to its corner and a high pass its corner to 20 kHz.
   - **Unique ids** are checked across profiles (`ensure_unique_ids`), e.g. a custom profile against the built-ins.
4. **Measuring a mixer** (proposed follow-up): a sine sweep through a channel, recorded (MDMA capture or a recorder), flat and with each band killed in turn, gives the real crossovers and slopes. This replaces the inferred edges and placeholder Qs, starting with the Xone:23's low split and the Xone:92's bell Qs.
5. **Custom profiles:** a copy of any built-in, edited in Settings.

### 4. Per node: storage, editing and serving

1. **One active profile per node (Decided).** Every browser and, later, the TUI on that node draw with it. A per-device override is an open question.
2. **Profiles are facts on the node's subject**, as dotted service fact kinds (ADR-053, ADR-035), written through the library: `console.waveform_profile` (a definition keyed by its id; a retract removes it) and `console.waveform_profile_active` (the active id). They survive a reprovision with the fact log, replicas carry them to the TUI and CLI, and their provenance is kept. **Fallback** if ADR-053 can't hold a node subject: a console-owned `<music_dir>/settings/waveform-profiles.json`, written atomically, behind the same API. Built-ins are code, never facts; an active id that names a missing profile falls back to `cdj-3`.
3. **API** (refusals are error statuses, never 200):
   - `GET /api/waveform/profiles` → `{active, bands: [{centre_hz, low_hz, high_hz}], profiles: [{id, name, builtin, normalise, silence_floor, bands: [{name, colour, range, gain, exponent, overview_gain}], weights: [[f32; 28]; n]}]}`; weights computed on the server (ADR-040);
   - `PUT /api/waveform/profiles/:id` saves a custom profile (422 invalid, with the error; 409 for a built-in id);
   - `DELETE /api/waveform/profiles/:id` (409 for a built-in or the active profile);
   - `PUT /api/waveform/active {id}` (422 for an unknown id).
4. **Settings → Waveforms** (a built-in Settings entry): the profile list and active selector, the custom editor (shape, frequency, slope or Q, colour), a live plot of each band's weight curve over the 28 bands with a preview on a recent track, and "Compute missing waveforms".
5. **Weighting happens in the browser, with server-computed weights:** a column is 28×4 multiply-adds; switching profiles is instant and costs no network. Server-side weighting would send 6× less data but refetch every tile on each switch.
6. **Spectrum routes** (console, in-process reads, the ADR-042 pattern):
   - `TrackInfo` gains `audio_hash: Option<AudioHash>` (`serde(default)`, additive); the view model gets `spectrum_url` (`/spectra/v1/<hex>`) or null.
   - `GET /spectra/v1/<hex>/meta` → `{version, per_second, sample_rate, frames, entries, tile_entries: 4096, levels: [...]}`.
   - `GET /spectra/v1/<hex>/<level>/<tile>` → `application/octet-stream`, `29 · n` bytes entry-major. Levels 0..=8: level k has `150/2^k` entries a second (peak = maximum, band = mean of linear energy, re-encoded); a tile holds 4096 entries.
   - Both routes: `Cache-Control: public, max-age=31536000, immutable` (the URL holds the AudioHash and the version). 404 when there is no file, 400 for a malformed hex or level, 404 past the end.
   - Payloads for a 6-minute track: phone overview (level 6) ~24 KB, desktop overview (level 4) ~98 KB, one editor tile (level 0, 27 s) ~119 KB, whole track native ~1.57 MB.
   - **TUI (later):** `LibraryRequest::SpectrumTile {audio, level, tile}` through the gateway, the same reader function.

### 5. Display

- **Canvas 2D**, not WebGL. A 256-entry table decodes codes to linear energy; display band energy `E_d = Σ w[d][b] · E_b`; each band's height is `H · min(1, g · E_d^p)` (below).
- **`layered`** (default): bands drawn low to high, back to front, each with height `H · h_d`, `h_d = min(1, g_d · E_d^p_d)` and 0 when `E_d` is below the silence floor (1e-5, −50 dB). Every display band carries its own `gain`, `exponent` and `overview_gain` (a `Curve`); the floor is the node's constant. See the calibration (2026-12-19) below; the earlier `min(peak, √2 · √E_d)` is gone. Two drawing modes, not profile properties: the zoomed view is mirrored about the middle; the overview is one-sided and stacked (below).
- **`blended`** (CDJ/Serato look, one shape of height `peak · H` coloured by the bands mixed in proportion to `√E_d`): blended removed 2026-12-19; W5 may reintroduce it with a calibrated rule. It was unused, uncalibrated and ignored the curves and the overview mode.
- Colours belong to the profile; the theme changes only the background.
- Each tile is rendered once per profile and level into an offscreen canvas; scrolling is `drawImage` plus a translate; a profile switch re-renders the visible tiles only (~170k multiply-adds for a 1500-column view, under 2 ms on a phone). Cues and bars from `/api/tracks/:hash/timeline` are drawn on top. The JS stays a thin view under the console's budget (ADR-040).

### 6. Accuracy

The display is an **energy sum** over third-octave bands weighted by an idealised power response, not a mixer filter applied to the audio: the spectrum inside each band is treated as flat, phase and overlapping summation are ignored, band-pass skirts leak by a few dB, and group delay is compensated at band centres only. It is good for the eye, not a measurement. The CDJ export never uses it.

### 7. Cost (bank measured on a Pi 5 2026-12-17, see §1.2; decode still an estimate, W3 measures)

- Per 6-minute 44.1 kHz stereo track: decode 1.5–4 s (estimate), plus multirate bank 1.60 s (measured 2026-12-17 with the bank filtering the mid, one channel, §1.3; the estimate was 1.2–2.3 s, plain measured 3.34 s against an estimate of 2.7–5.3 s; the earlier two-channel run was 3.56 s multirate, 8.32 s plain): 1.5–4 + 1.6 ≈ 3–5.5 s in total. Hi-res tracks about twice that.
- Storage: 4.35 KB/s, about 1.57 MB per 6 minutes; about 1.5 GB for today's ~900 tracks, about 17 GB for 10,000 tracks.
- Backfill (3–5.5 s per track, one core): 10,000 tracks is 30,000–55,000 s, about 8–15 h of one core, about 17–31 h of wall time when idle (twice), about 33–61 h while playing (four times). Today's ~900 tracks: 2,700–4,950 s, about 0.8–1.4 h of one core, about 1.5–2.8 h of wall time when idle.
- Ingest adds about 5 s of background work per track.

### 8. Slices

| Slice | What | Depends on |
|---|---|---|
| W1a | `waveform::spectrum` band table and format constants | — |
| W1 | `SpectrumBuilder` (plain bank as oracle, multirate bank, group-delay shift, quantisation, `.mdsp` read/write, `Spectrum::tile`), timing example (`spectrum_timing`); **the multirate gate is decided: multirate (§1.2, measured 2026-12-17)** | W1a |
| W2 | `components/waveform_profile`: model, validation, weights, built-ins, fact codec (deferred, W5) | W1a (parallel with W1) |
| W3 | Library: spectrum step on the identity worker, store, GC, `TrackInfo.audio`, CLI `--spectrum`; Pi measurement | W1, ADR-036 §7, the identity worker |
| W4 | Console spectrum routes, `spectrum_url`, `api.d.ts` | W1; `TrackInfo.audio` (stubbable) |
| W5 | Profiles: node facts (or the fallback file), `/api/waveform/*`, Settings → Waveforms | W2; ADR-053; W3 for the button |
| W6 | Console overview waveform: renderer, tile cache, layered bands (`blended` removed 2026-12-19), cues on top | W4; W5 for switching |
| W7 | Scrolling waveform for the beatgrid editor | W6 |
| W8 | TUI spectrum tiles and a terminal renderer | W3, W2 |
| M1 | Mixer measurement tool (sweep, record, fit crossovers/slopes/Q) | — (independent) |

No lockstep release is needed: the new fields are additive and every route and request is new.

### As built (W6 / beat grid editor 1d-3, 2026-12-17)

The overview waveform in the console's preview (ADR-067 §10) differs from the plan above in these ways:

- **The strip is always dark** (CDJ screen look) in both themes. This supersedes "the theme changes only the background" of §5 for the strip: only the page around it follows the theme.
- **The profile choice is per browser** (localStorage `mdma-waveform-profile`, a picker on the overview listing the profiles by name) until W5 makes it per node; the default is the node's `active` profile, also when storage is unavailable or the remembered id is gone.
- **Progress** is the played part under a translucent black wash plus an accent playhead line; no solid fill over the waveform.
- **The overview never draws beats or bars**, only phrase lines and cue ticks/pins on top. One duration, the spectrum's `frames / sample_rate`, places the waveform, the phrase lines, the pins, the playhead and seeks; the player's total is used only when there is no spectrum.
- **Caching is per whole track, not per tile and level:** meta and the tiles of the chosen level are fetched once per spectrum, and one offscreen surface is rendered per (spectrum, width, height, profile); a redraw only copies it. Only the newest surface of a spectrum is kept, and everything is forgotten when the previewed track changes or the preview ends.
- **Compute waveform.** Without a spectrum (no `spectrum_url`, or meta 404) the bar stays plain with a "No waveform yet" hint and a "Compute waveform" action, which calls `POST /api/tracks/:hash/waveform` (an addition to §4.3's API list): 202 `{"status":"queued"}` or 200 `{"status":"complete"}`, 404 for an unknown track. After "queued" the spectrum is asked for again after 5, 10, 20 and 40 s (the catalogue is re-read first if the track had no `spectrum_url`), then the row says "Not available yet" and stops; a spectrum can be missing for good (for instance when the disk is too full). "complete" re-reads once and shows no action if there is still nothing. A 502 means a node too old for the route: the action is hidden quietly. A missing spectrum is never an error toast; 5xx loading the spectrum or a tile is shown as "Waveform unavailable (status)".
- The spectrum routes answer 404 with `Cache-Control: no-store`, so a spectrum computed a moment later is seen.
- **The editor has the picker and a colour legend (2026-12-19).** The beat grid editor shows the same profile picker as the preview timeline (one shared `profilePicker`); choosing a profile changes the overview and the scrolling view together and is remembered per browser as above. Under the waveform a colour legend lists the active profile's bands, a swatch and the band's name and range, generated from the profile (no colour table in the browser). `GET /api/waveform/profiles` gained `range` on each display band, a label worded by the node from the band's shape ("< 265 Hz", "265–760 Hz", "> 2.1 kHz", "bell ~320 Hz"); the browser does not derive it.

### Calibration against rekordbox's own 3-band data (2026-12-19)

Goal: MDMA's waveform looks like rekordbox's. Display only; the CDJ stick export is unchanged (§6).

**Method (redo it once cdj-media reads PWV7; the typed reader is cdj-media#13).**
1. Take tracks that rekordbox exported to a stick: the ANLZ `.EXT` file holds `PWV7` (3-band waveform detail: per entry three bytes low, mid, high, 0..127, 150 entries a second) and `PWV6` (the overview, 1200 entries). Twelve tracks were used.
2. Compute MDMA's spectrum of the same audio (§1) and, per time step, the display energy `E_d = Σ w[d][b] · E_b` of a candidate band shape (linear mean-square, the browser's own `displayEnergy`).
3. Fit the rekordbox byte of each band against `E_d` per band: `h_d = min(1, g_d · E_d^p_d)` as a fraction of 127, searching the shape (corners and slopes) together with `g` and `p`, scoring by the mean absolute error (MAE) of the byte, cross-validated across tracks.

**Findings.**
- Rekordbox's per-band height is a fixed per-band power law of the band energy. There is no per-track normalisation and no clamp to the full-band peak.
- The old `min(peak, √2·√E_d)` scored MAE 10.9 / 12.5 / 4.9 (low / mid / high, of 127).
- A silence floor is needed: the power-law low band would otherwise draw a line through silence. `E` below −50 dB (1e-5) draws nothing. −60 dB (1e-6, the first choice) left a faint centre line through silent breakdowns where rekordbox draws nothing; 1e-5 was chosen on that finding, and 1e-4 was not shown to be clearly better (no scratch render could be made of it).
- The PWV6 overview is stacked and mono: one-sided from a baseline, low at the bottom, mid on top of it, high on top of that. It is a per-slot MEAN of energy, not a peak-hold, and rekordbox applies a per-band gain on `h(mean E)`: about 0.51 for low, 0.64 for mid and 1.88 for high (a single least-squares scale for all three would be 1.40). The PWV7 zoom is mirrored and layered: low at the back, then mid, then high in front.

**Fitted `cdj-3`** (`independent`, as the fit was made):

| Band | Shape | g | p | CV MAE (of 127) |
|---|---|---|---|---|
| low | `low_pass 300 bw6` | 0.97 | 0.33 | 6.8 |
| mid | `band_pass 180–1800 lr12` | 2.28 | 0.45 | 6.6 |
| high | `high_pass 10000 bw6` | 11.9 | 0.70 | 4.2 |

High-band shape: the `bw6` at 10 kHz (a +6 dB/oct tilt) is the best fit; `high_pass 4000 lr12` is nearly as good. `bw6` at 10 kHz was chosen. A re-fit matched within noise (low 0.98/0.33, mid 2.09/0.43, high 15.0/0.74); the built values are kept.

**Per-profile curves.** Each profile keeps its own edges, slopes, colours and `normalise`: they model the mixer's EQ split. Every band's `(gain, exponent)` is fitted against rekordbox's PWV7 with 5-fold cross-validation by track (MAE in PWV7 bytes of 127), by one rule:
- A band that roughly matches a rekordbox band (the lowest band, the highest band, and a mid that lines up with rekordbox's 180–1800 Hz mid) gets a **free fit** of `g` and `p`.
- A mid-region band that does not line up with rekordbox's mid gets **`p` fixed at 0.43 and `g` fitted**. This keeps the mixer split's dynamics and separates the two middle bands of 4-band profiles.
- A band with no rekordbox counterpart is best-effort; the fits flagged **poor** (CV MAE ≥ 9.8) are listed below.
Zoom curves `h = min(1, g · E^p)` (free fit unless marked `p fixed`):

| Profile | Low | Low mid / mid | High mid | High |
|---|---|---|---|---|
| `cdj-3` | 0.97 / 0.33 — 6.92 | 2.28 / 0.45 — 6.52 | – | 11.9 / 0.70 — 4.12 |
| `xone-92` | 0.95 / 0.32 — 6.89 | 1.95 / 0.39 — 7.36 | 3.09 / 0.43 (p fixed) — **11.98** | 6.77 / 0.82 — 4.09 |
| `xone-92-eq` | 0.96 / 0.32 — 6.91 | 1.57 / 0.43 (p fixed) — 8.12 | 2.74 / 0.43 (p fixed) — **10.87** | 6.95 / 0.80 — 3.97 |
| `xone-24` | 0.97 / 0.34 — 6.95 | 2.32 / 0.43 (p fixed) — **12.07** | – | 6.35 / 0.71 — 3.96 |
| `xone-23` (= `xone-24`) | 0.97 / 0.34 — 6.95 | 2.32 / 0.43 (p fixed) — **12.07** | – | 6.35 / 0.71 — 3.96 |
| `xone-24-4` | 0.97 / 0.34 — 6.96 | 3.12 / 0.43 (p fixed) — **11.07** | 3.04 / 0.43 (p fixed) — **15.32** | 5.86 / 0.69 — 3.95 |
| `xone-px5` | 0.96 / 0.33 — 6.92 | 2.17 / 0.43 (p fixed) — **11.12** | – | 6.21 / 0.71 — 3.95 |
| `pioneer-classic` | 0.94 / 0.31 — 6.89 | 1.28 / 0.34 — 8.97 | – | 6.17 / 0.70 — 3.96 |
| `pioneer-v10` | 0.94 / 0.31 — 6.90 | 1.61 / 0.35 — 8.77 | 2.98 / 0.43 (p fixed) — **12.92** | 5.79 / 0.78 — 4.08 |

Each cell is `g / p — CV MAE` (PWV7 bytes of 127, 5-fold by track); **bold** is a poor fit (≥ 9.8). The `cdj-3` MAE is the re-fit's (the built values are within noise of it). The poor fits are bands with no rekordbox counterpart (the mixer's own splits), so they are best-effort. The curves are data in `waveform_profile::builtin`.

**Overview, stacked mono.** The overview draws per column, from the baseline up (low at the bottom, each band on top of the one below), one-sided: each band's height is `overview_gain × h(mean E)`, where `h` is the same curve as the zoom and `E` is the column's mean energy (the spectrum folds a column as the mean of the linear energies of its entries, not a peak-hold, as rekordbox's PWV6 does). There is no other per-band treatment. The `overview_gain` is rekordbox's PWV6 per-band gain, of the rekordbox band the band targets: lows 0.51, mid-region bands 0.64, highs 1.88 (a single least-squares scale for the three would be 1.40; the per-band gains replace the earlier fixed sum of 1.5, which is gone). A column whose stack still passes the strip is shrunk to fit with the proportions kept. In 4-band profiles both middle bands get the mid overview gain (0.64), so the mid region stacks taller than rekordbox's single mid. The zoomed view stays mirrored and layered, low at the back and high in front, for every profile.

### Calibration 2026-12-20: what rekordbox draws

The 2026-12-19 fit reproduces rekordbox's stored bytes, but rekordbox does not draw a byte at byte/127. The scale was measured from real rekordbox screenshots, decoded and aligned to PWV7 by cross-correlation (r 0.92).

- **Zoom (mirrored, layered).** Rekordbox draws low at about 1.4 × byte/127 (clipped at full height, often) and mid at about 1.23 ×. High is a thin core at about 0.7–0.9 × and only loosely tied to the byte, so there is no evidence to change it.
- **Overview (stacked).** Rekordbox draws per-band weighted stacks (about 1 / 0.56 / 0.4 on PWV6) and normalises per track, so the whole track fills the strip.

MDMA now uses:
- Zoom gains: every profile's low-region band gain ×1.44 and mid-region band gain ×1.23 (low mid and high mid of 4-band profiles count as mid-region); high gains and all exponents unchanged; the `min(1, …)` clip stays. `cdj-3` becomes low 1.40, mid 2.80, high 11.9. The tables above (and their CV MAE, which is in bytes) show the 2026-12-19 fit; the built gains are scaled as stated.
- Overview gains on `h(mean E)`, by region for every profile: low 1.0, mid 0.5, high 2.0 (mid 0.5 rather than 0.6: closer to rekordbox's thin amber rim).
- Per-track overview normalisation: one factor per track so the 99th percentile of the columns' stack totals fills the strip; columns above it shrink proportionally (as overflow already did). It is presentation scaling in the browser (`overviewScale`), using the columns it already has.

This partly supersedes "no per-track normalisation" above: that still holds for the zoom, which stays fixed-scale; the overview is now normalised per track. The CDJ export is untouched.

Open: rekordbox's exact per-track rule, and its white (high) drawing.

**API.** `GET /api/waveform/profiles` adds, per profile, `silence_floor` (1e-5), and per band `gain`, `exponent` and `overview_gain`; the browser derives nothing else.

### Calibration round 2 (2026-12-20)

Measured by pixel sampling of Joakim's rekordbox screenshots. Display only; the export is untouched.

- **Two-tone mid (measured, not alpha).** Rekordbox draws four opaque colours in the zoom. Mirrored about the centre, back to front: the mid at full height Hm in light amber (242, 170, 60); the low at Hl in blue (33, 82, 217); the mid core at 0.77·Hm in dark amber (169, 106, 38); the high in white (243, 235, 217). When the low is above the mid, blue covers the light rim and the dark core shows in front; when the mid is above the low, the rim shows and blue is only a sliver between 0.77·Hm and Hl. The profile carries this as band data: `core { fraction, colour }` on the cdj-3 mid, served per band (`null` for none). A band with a core is drawn twice: in full at the very back, and its core in the band's own place in the order. No other profile has a core: the Xone:92 EQ is the only other Independent profile and its four bands have no counterpart of rekordbox's mid. The cdj-3 colours are the measured ones.
- **Mid x1.5, not x1.23.** Round 1 measured the dark core as the mid's height. The core is 0.77 of the mid, so the mid is 1.23 / 0.77 ≈ 1.6 of the stored byte, fitted to x1.5 of the original: cdj-3 mid gain 3.42 (was 2.80). The low stays 1.40 and the high 11.9; exponents unchanged. The other profiles' mid-region gains are scaled by 3.42/2.80.
- **Headroom 0.62.** Rekordbox's full scale is 0.62 of the half-height: it clips there and leaves headroom. After clipping each band at 1, the zoom multiplies the drawn height by `zoom_headroom` (0.62, served per profile, the same for all), in one place.
- **1200 overview columns.** The overview has a fixed 1200 columns per track (one per entry for a track with fewer), each the mean linear energy over its entry range (ranges as equal as possible, the remainder spread deterministically), then h(mean E) × overview gain, stacked; the canvas stretches the columns over the width as bars. Before, one column per device pixel averaged only 8 to 14 entries and was spiky.
- **Overview gains** low 1.0, mid 0.41, high 2.0 (mid was 0.5), by region for every profile.
- **Median → 0.45.** The per-track normalisation is now the median column stack mapping to 0.45 of the strip (`medianScale`; was the 99th percentile to 1); columns that then pass the strip are shrunk to fit as before.

Open, deferred: rekordbox equalises the overview per band and per track, so on Interhemispheric its amber and white are thicker than any fixed gain gives.

### Calibration round 3 (2026-12-20)

Measured from Joakim's rekordbox screenshots. Display only.

- **Outer-band rule.** The outer colour of the zoom is the taller of the low and the mid: if Hl > Hm, 0..Hl in blue, otherwise 0..Hm in light amber; then the dark core at 0.77·Hm, then the white high. Blue shows only as the outer envelope, never as a sliver inside the amber (round 2's draw order did). Blue is visible in 9% of columns on Understanding and 95% on Interhemispheric, matching rekordbox. Generic: a band with a core competes with the first band (the low) for the outer layer; profiles without a core are drawn as before. `zoomLayers` keeps the same layers for every column and gives the loser height 0.
- **Low zoom gain 1.60** (was 1.40; the other profiles' low-region gains scaled by 1.60/1.40, the exponents unchanged). Slightly hot on bass-heavy material: 27% of blue columns clip against rekordbox's 20%, so 1.5-1.55 is the fallback.
- **Overview low gain 0.88** (was 1.0), mid 0.41 and high 2.0 unchanged, by region for every profile: the overview reuses the zoom curve, so the low drops to keep the overview match. Median 0.45 unchanged.
- Still open: the overview's per-band normalisation.

## Alternatives considered

- **Compute a stored waveform per profile** (option 1, ADR-036's sketch): every new or edited profile means a library-wide recompute. Rejected.
- **An FFT in the browser from the audio:** streams decoded audio per view, costs phone CPU and battery, and adds a second decoder with a different time zero. Rejected.
- **Store only the 3-band envelope:** can't show 4 bands or other crossovers. Rejected.
- **An STFT bank:** smears the bass in time. Rejected.
- **A stored pyramid, or planar layout:** doubles storage, or breaks contiguous tile reads. Rejected.
- **Band planes at 75/s** (half the storage): not chosen; a cheap v2 if disk space bites.
- **Weighting on the server:** smaller, but refetches on every switch. Rejected.
- **Spectra as facts:** too big for facts and replicas. Rejected.

## Open questions

1. Can ADR-053's dotted service facts live on a node subject, or does W5 use the fallback file?
2. A per-device profile override on top of the node's?
3. The Xone:92 bell Qs and the inferred isolator slopes and edges (Xone:23 low split, Pioneer): measure (M1) or tune by eye.
4. Does the layered height rule (`√2 · RMS`, clamped to the peak) look right next to rekordbox? **Resolved 2026-12-19:** per-band power law, see the calibration.
