# ADR-069: Beat grids at rekordbox precision

## Status

Accepted, 2026-12-20 (Joakim's plan, architect-reviewed; slices S1, S2 and S3 built, S4 planned).

- **Amends:**
  - ADR-005 (the rekordbox round-trip contract): the grid MDMA holds is rekordbox's to the ms, not to hundredths of a BPM.
  - ADR-059 §2 (units), §7 (comparing grids) and §8 (wire): the model holds nanoseconds and billionths of a BPM (`first_beat_ns`, `nano_bpm`; the reserved `micro_bpm` is superseded, §2); the wire carries them beside the legacy fields.
  - ADR-057, Precision (decision 8): a stick grid is no longer "whole ms and hundredths of a BPM".
- **Builds on:** ADR-005 (rekordbox is the master for grids), ADR-045 (cdj-media owns the formats), ADR-053 (tolerant readers), ADR-056 (tests in memory), ADR-066 (stick import).
- **Issues:** #247 (constant-tempo grids declined as variable), #205 (finer BPM precision).

## 1. Context

- **#247.** Rekordbox's grids are constant tempo, and MDMA declines many of them as "variable tempo". The cause is lost precision, not variable tempo.
- **Two ways precision is lost:**
  1. **Tempo in hundredths of a BPM.** "Understanding" is really 81.2166 BPM: the first beat at 520 ms and the last at 267 953 ms, 362 intervals on, so 738.765 ms a beat. MDMA stores 81.22, a period of 738.734 ms: 0.031 ms a beat, 11.2 ms by the end.
  2. **The first beat in whole ms.** Even with the exact period, an anchor held in whole ms cannot reproduce every rekordbox beat to the ms: rekordbox's anchor has fractions of a ms, and each beat is rounded or floored from it.
- **The rule (ADR-005):** rekordbox's grid is the truth, so MDMA must put every beat on the same ms rekordbox has.
- **What the inputs hold:**
  - The **stick** has every beat in whole ms, with its bar position and a stated tempo in hundredths. MDMA stores the fitted grid in ns and nBPM (§4).
  - The **XML** has `Inizio` with 3 decimals of seconds and `Bpm` with 2 decimals. Measured on a 2026-12-08 export, about 40% of tracks have several anchors, because rekordbox re-anchors to carry drift. The XML import is to be retired in favour of the stick workflow, so its anchors are not treated as exact evidence (§4).

## 2. Representation: nBPM and a ns anchor

- **`music_primitives::NanoBpm`**: a newtype over `NonZeroU64`, billionths of a BPM, in the range of `Bpm` after rounding (19.995 to 999.994999999 BPM). `to_bpm()` rounds half up to hundredths and cannot fail.
- **`music_primitives::BeatGrid`** stores `first_beat_ns: i64`, `nano_bpm: NanoBpm`, `beats_per_bar`, `beat_one`. One representation and one arithmetic path:
  - Legacy values convert exactly: ms × 10⁶, hundredths × 10⁷. `BeatGrid::new` is that conversion; `legacy_units()` says whether a lattice is exactly such a value.
  - `beat_ms(n)` is `round_half_up((first_beat_ns + n · 60e18 / nBPM) / 10⁶)`, in `i128`. No floats. `beat_frame`, `nearest_beat_number` and the editor's beat iteration use the same exact arithmetic.
  - `bpm()` is the rounding of the fine tempo; `first_beat_ms()` the rounding of the fine anchor. `Bpm` (hundredths) stays the library's BPM type and what filters show.
- **Headroom.** The largest product is `n · 60e18` and `anchor · nBPM`. A beat number is computed up to 2·10¹⁷ (the slowest beat is 60 ms, so past it a beat is further than any i64 of ms): there the product is 1.2·10³⁷, under the 1.7·10³⁸ of an `i128`. Past it `beat_ms` and `beat_frame` saturate by rule (for `beat_ms` that is the true answer). `beat_frame` is exact for every other beat number and every `u32` rate (a division that splits off whole multiples first, so `x · rate` is never formed); the beat search `beats_in_frames` is for rates up to 1 MHz and finds none above (its split product stays under 6·10³⁷). A test runs the extremes.
- **Edits.**
  - A nudge stays 1 ms: it moves `first_beat_ns` by exactly ±10⁶ · Δ, so every `beat_ms` moves by exactly Δ.
  - Bar and phrase edits touch only `beat_one`.
  - ×2 and ÷2 will apply to nBPM when such an edit exists; none does today.
- **Exactness of comparison.** `same_lattice` compares the nBPM, the bar length and beat 1 as the exact rational `anchor + beat_one · period` (integers, no rounding). Two legacy grids compare as before; a legacy grid converts exactly before it meets a fine one.
- **Why not µs and µBPM** (the first design, never shipped): see the measurement in §4. `micro_bpm` (reserved in ADR-059 §2) is superseded by `nano_bpm`.

## 3. Wire format: the fine fields beside the legacy ones

`MusicValue::BeatGrid` keeps `first_beat_ms`, `bpm`, `beats_per_bar`, `beat_one`, `method`, and gains two optional keys. An illustrative fine grid (the numbers are made up; its legacy fields are their rounding):

```json
{"t":"BeatGrid","v":{"first_beat_ms":520,"bpm":8122,"beats_per_bar":4,"nano_bpm":81216600000,"first_beat_ns":520300000}}
```

- **New fine grids always write both fine fields.** The legacy fields are always their rounding (anchor half up, tempo half up).
- **A line without the fine fields reads exactly as before**, and a legacy line re-serialises byte-identically (the new keys are skipped when absent).
- **If a line's legacy and fine fields disagree, the fine ones win.** If only one fine field is present, the other is the legacy one, converted exactly. In memory the two are one value (`fine: Option<FineLattice>`), read tolerantly from the wire and written whole.
- **Old readers.** `BeatGrid` has no `deny_unknown_fields` anywhere, so an old reader (the Mac CLI) ignores the new keys and reads the legacy fields, which are the rounding. The console's grid JSON gains `nano_bpm` and `first_beat_ns`, and an edit's `expect` always echoes them (both fit in a JS number: under 2⁵³).
- **The positive marking.** `music_facts::BeatGrid::precision()` is `GridPrecision::Fine` when the fine part is present and `Hundredths` when it is not. A legacy grid is never taken for an exact one by coincidence (a fine grid that happens to sit on whole ms and hundredths is still `Fine`). `library_projection` exposes it for the shown grid (`beat_grid_precision`) and for rekordbox's own grid (`rekordbox_grid_precision`), so a report and the console can list the tracks that are still at legacy precision.
- **An edit keeps the precision of the grid it edits** (`with_lattice_of`, the one place): a nudge or a bar or phrase start of a legacy grid is written in legacy form (no fine fields) while the result is whole ms and hundredths, so a user edit never marks a hundredths grid as exact; a fine grid stays fine. Only a lattice that needs sub-ms or sub-hundredth units makes a legacy grid fine (nothing in the editor does). The method is kept.
- **Mixed versions.**
  - An old writer that retracts or copies a grid by its legacy value drops the fine fields: the copy is a legacy grid, at the rounding, and says so. A retract names the value as stored, so an old retract of a fine grid does not cancel it.
  - A console page cached from before this sends an `expect` without the fine keys. Against a fine grid it is refused with 409 (the grid changed) until the page is reloaded; against a legacy grid, which converts exactly, it works.

## 4. Classification: the exact-reproduction fit

`music_primitives::fit_beats(&[(index, ms)]) -> Result<FineGrid, NotConstant { worst_ms, worst_index }>`, next to `BeatGrid`, is an exact (Chebyshev-feasibility) fit. `fit_beats_stated` is the same for a stated tempo in hundredths.

- **Rule** *(amended: see "Measured tolerance" below)*. The beats are **Constant if and only if** there is a lattice (a whole-ns anchor `A` and a whole-nBPM tempo) with `|A + n·P − tₙ| ≤ 0.75 ms` for every beat. A lattice that has every beat on its very ms (`tₙ − ½ ≤ A + n·P < tₙ + ½` ms, the rule `beat_ms` rounds by, half up, so `beat_ms(n) == tₙ` whether rekordbox rounds or floors) is tried first and preferred, so a clean list keeps the grid it always had; the tolerance is the fallback. It is decided in exact integers, no floats.
- **The exact method** (no search window):
  1. **The tempo interval.** Every pair of beats bounds the beat length to `P ∈ ((Δt − 1)/Δn, (Δt + 1)/Δn)` ms (open). The feasible `P` is the intersection: its upper bound is the flattest slope from a beat to a later one raised by 1 ms, its lower bound the steepest slope to one lowered by 1 ms. Each is a tangent to a convex hull, found by a binary search, so the whole is O(N log N) in integers (fractions compared by cross-multiplication in `i128`). `ν = 6e13 / P` turns it into an interval of nBPM.
  2. **The allowed tempos.** All of them (the ±0.005 BPM band of the stated hundredth is gone, see "Measured tolerance"); the interval is cut to whole nBPM.
  3. **The pick** (the same beats always give the same grid, and the beats of the grid give it back): the stated tempo if it is feasible; otherwise the whole nBPM nearest the interval's centre. If no whole-ns anchor fits that one, the neighbours in the interval are tried outward, exhaustively: the interval bounds the count.
  4. **The anchor.** For a tempo ν the anchors with `A·ν` in `[(Tₙ − 500 000)ν − n·60e18, (Tₙ + 500 000)ν − n·60e18)` for every beat (T in ns) form an interval of whole ns; a whole-ms anchor if one is inside it, otherwise its centre.
  5. **Inputs.** Beat numbers and times (ms) within 10¹² (a beat list of 10¹² beats or 30 years is not a track); a bigger input is declined, never wrapped.
- **Also required** (these are not the fit's): every beat has the same stated tempo; the bar positions run on 1-2-3-4 from the first downbeat. The fitted tempo need not round to the stated one.
- **One measure of how far off.** `NotConstant::worst_ms` is the error of the best lattice at any tempo, at least 0.75 (a float, for the report only, never a decision); the report prints it for the off-grid cause only.
- **Declines.** A track is declined only when no lattice exists at any tempo, or none can be written in whole ns and whole nBPM. The first is the track; the second is the units (below).
- **Why nanoseconds and nano-BPM: the measurement.** The strip of feasible lattices (the tempos and anchors that put every beat on its ms) narrows as the beats grow: its anchor width is about `2·10⁶ ns / N`, and its tempo width falls faster, about 1/N² in the area. Measured with the first design (µs, µBPM) on lattices with a real tempo and anchor (to the ns and nBPM, as rekordbox has them), rounded as rekordbox does, 20 per case, at 120–175 BPM, by whether the strip held a whole µBPM that also admitted a whole-µs anchor:

  | Length | Beats | Representable (of 20) |
  |---|---|---|
  | 1 h | 7 200–10 500 | 0–2 |
  | 2 h | 14 400–21 000 | 0–1 |
  | 3 h | 21 600–31 500 | 0 |

  So the tempo strip was about 0.1 µBPM wide at 7 200 beats, about 0.7 µBPM at an ordinary 960-beat track (a fifth of such tracks would have been declined) and every long mix. The units are now `i64` ns and `u64` nBPM, a thousand times finer each: the strip then holds whole lattice points to about 10⁵ beats (some 13 h at 130 BPM), which is the stated limit. A real lattice, generated a thousand times finer than the units, is constant and reproduced in the property tests up to 2 000 beats (all of 120–175 BPM, rounded and floored) and in four fixed cases of 20 000 beats (2.5 h at 130 BPM) and 30 000 beats (175 BPM), rounded and floored; the 932-beat edge (anchor half a ms from a whole ms) and a 19 500-beat mix are named tests. The limit is by scaling beyond 30 000 beats, not measured further.
- **Stick beats are the evidence.** The stick hands over every `PQTZ` beat as `GridEvidence::Beats(Vec<StickBeat>)` on the rekordbox track model (`rekordbox_xml::xml`, classified by `classify_beats`); the XML's `<TEMPO>` set stays `GridEvidence::Anchors(TempoSet)`. Both go through `GridEvidence::classify`; the XML's anchors go through the same fit, with `Inizio` in whole ms (an anchor's beat number is the nearest to its distance in beats from the first anchor).
  - A beat with no tempo is left out of the grid; the beats keep their `PQTZ` numbers, so it is a gap, not a break.
  - A deviation names the beat by its `PQTZ` number, and only an off-grid one has an offset.
- **XML grids are never `Fine`, and the lattice classified is the one written.** The XML's anchors are not exact evidence (whole ms, two decimals of a BPM) and the import is to be retired. A set is constant only when the legacy grid, the stated hundredths with a whole-ms anchor, has every anchor on its very ms; that grid is what is written, so the classification and the write cannot disagree. Anchors that carry a drift (rekordbox's real tempo is not its stated one) are variable for the XML, by 1 ms or more: the stick, which lists every beat, is where the real tempo is read. Only the stick produces `Fine` grids.
- **The 5 ms XML tolerance is gone.** An anchor is on the grid when the lattice has it on its very ms.
- **Beat 0 stays the stick's first downbeat**, as `classify_beats` has it (it was the first anchor before), so `CueOnBeat` indices name the same musical beats. A stick whose first beat is not a downbeat keeps that earlier beat for the pre-V3 comparison (`LegacyStickRebuild`, ADR-059 §8).
- **Copies of a track.** Rekordbox copies of one library track are one grid when each copy's lattice has the other's beats to within `COPY_TOLERANCE_NS` (2.75 ms = the 0.75 ms of a copy's own tolerance plus up to 2 ms of shift between copies) and their bars agree (`BeatGrid::reproduces_within`, `same_bars_within`), not when they are equal in fine units: two copies whose lists differ by a few nBPM, or by 1 to 2 ms over the whole grid, are one grid, and conflict only when a beat does not reproduce. On the measured stick the copies that did not agree at 1.75 ms were Sunburst (−2..−1 ms) and Something Blue (+1..+2 ms), at 2.18 and 2.23 ms; the next-smallest real shifts are 10 ms or more, so a 4 ms or 20 ms shift, or half or double the tempo, is still a conflict. The tolerance is deliberate: copies 0 to 2 ms apart are merged, not reported as conflicts.
  - **The surviving copy** is chosen deterministically, however the copies are ordered: the copy whose grid is the one the library already holds (so what is stored is not written over), else the copy with the most beats, else the lowest rekordbox track id (`GridChoice::preferring`, `choose_grid`).
  - **The merge is reported** on the grids-only row (`GridRow::note`, the `note` column of the report file): "2 copies within 2 ms, kept #451". A fitted tempo more than 0.1 BPM from the stated one is noted too (the measured worst is 0.076).
  - **The stored grid is compared exactly.** `same_beats` (the stick against what the library holds) compares the two lists of whole-ms beats for equality and the bar phase for 0: the tolerance is for fitting and for comparing copies, not for what is stored, so a grid a ms later is another grid (edited in rekordbox).
- **Measured tolerance** *(amended 2026-12-20, from the stick of 1 136 tracks; 192 stick copies were classified Variable)*. All 192 had one stated tempo, no zero-tempo beats and continuous bars, and all fit a constant grid within 0.75 ms when the tempo is free.
  - **Rekordbox's PQTZ is not a clean rounding of one lattice.** A few beats a track sit 0.03 to 0.25 ms beyond the half ms (176 copies): Depth (128.00, 778 beats) 0.500, Energy Lake 0.535, Björk's Mutual Core 0.728, the rekordbox demo tracks. The worst seen is 0.728 ms.
  - **The stated tempo is not always the beats' tempo** (16 copies): the beats are constant at a tempo 0.0057 to 0.076 BPM off the stated hundredths (Obsidian: stated 153.76, beats 153.836; Proportional Function 128.01 vs 128.049; Smash Bowser 130.00 vs 130.041).
  - **Tolerance.** A beat is on the grid when `|lattice − tₙ| ≤ ½ ms + 0.25 ms` (`BEAT_TOLERANCE_NS`, 750 000 ns), so every beat is within 0.75 ms of rekordbox's value and never more than 1 ms. One constant serves the fit (the pair bounds, the anchor), `BeatGrid::reproduces` and so `same_beats` and the copy comparison, and the XML's legacy check.
  - **Free tempo.** The beats decide the tempo: the allowed tempos are every nBPM the beats allow, and the stated tempo is preferred when a lattice at exactly that tempo fits. The stated BPM stays the BPM fact (the label); only the grid's tempo comes from the fit. The pick, in order: the stated tempo with every beat on its very ms; the beats' own tempo (the middle of the feasible tempos) on the ms; the stated tempo within the tolerance; the beats' own tempo within the tolerance. Exact-on-the-ms always wins over within-the-tolerance (rekordbox's grid is the truth: a clean track keeps the grid it always had; the probe showed a stated-first order moving 110 such copies by up to 0.74 ms); the stated tempo only breaks the tie within a tier. The anchor is the whole ms nearest the middle of the feasible anchors if one is feasible, else that middle.
  - **The stated BPM is the label** through the separate BPM fact, whatever the grid's tempo. The grid's legacy hundredths field is the rounding of its fitted tempo, so it may differ from the stated hundredth by one in edge cases (a real tempo at the edge of its hundredth, a stated tempo that does not fit). `tempo_note` flags a gap over 0.1 BPM on the grid row.
  - **The XML keeps its legacy rule** (the stated hundredths and a whole-ms anchor must reproduce every anchor), now within the tolerance, as one function (`music_primitives::fit_legacy`): the stated tempo, the whole ms nearest the middle of the feasible anchors, and nothing else. An anchor set that only fits at another tempo is variable for the XML, with no offset to name.
  - **Why it declined** (`NotConstant::reason`): `TooFar { worst_ms }` when no lattice at any tempo is within the tolerance (the best one's worst distance is the measure, printed only for the off-grid cause), `NotRepresentable` when one is but cannot be written in whole ns and nBPM (or the beats say nothing of a tempo). No floored figure is printed as a measurement.
  - **Consequence.** Where a list is not a clean rounding, the exported beats (`beat_ms`) may differ from rekordbox's by 1 ms on a few beats; `beat_ms` still rounds half up for display and export.
  - **Counts.** Variable tempos and grid conflicts are counted in library tracks, in the console as in the report file; the grids-only re-read counts them from its rows' verdicts (`NowVariable`, `Conflict`), the very rows the TSV lists.

## 5. Comparison *(built: S3)*

- **Stick precision compares beats** (`Precision::STICK` is `by_beats`). Two exact grids are the same when they put the same ms beats over `0..span` (the stick's last beat) and the same bar phase: `rekordbox_import::grid::same_beats`, by `BeatGrid::reproduces` both ways and `bar_phase_offset_ms`. It no longer compares "the same hundredths": `same_bpm` rounds an exact grid back to hundredths and called it unchanged, so the backfill would have written nothing.
- **XML precision is unchanged**: hundredths and an ms anchor. An exact grid read at the XML's precision is its rounding, so an XML import after a stick import is `Unchanged`; it does not undo a fine grid.
- **`GridCase::FinerPrecision`**: the rekordbox grid the library shows (`rekordbox_beat_grid`, with no edit in MDMA above it) is `Hundredths`, the incoming grid is `Fine`, and they agree at the stored precision. It always writes, even when the two put every beat on the same ms, so the marker spreads. It is worded and counted as a *precision upgrade*, never "edited in rekordbox" (`ChangeWhy::PrecisionUpgrade`).
- **Supersession** is the import's existing order (`plan_write`): retract the legacy grid verbatim, then assert the exact one. A cut after the retract leaves no rekordbox grid, so the re-run sees `New`; a finished track is exact against exact, `Unchanged`. Idempotent and resumable.

## 6. Export *(planned: S4)*

`Grid::Beats`: the stick export writes every beat of the lattice (`beat_ms(n)` with its bar position and the stated tempo), not a constant grid rebuilt from a whole-ms anchor and hundredths. A CDJ then shows rekordbox's own beats.

## 7. Backfill *(built: S3, `mdma rekordbox import <stick> --grids-only`)*

Grids already in the library are legacy precision. A grids-only re-read of the stick upgrades them.

- **The mode** is `Kinds::grids_only` (the CLI flag `--grids-only`, which does not combine with `--skip`, `--no-audio` or `--verify`; `--only-playlist` still chooses the tracks). It rides the existing selection, so the node's stick job (`mdma-usb`) takes it through `Selection.kinds` unchanged. A CLI run reads the stick's pdb and ANLZ files only: the transport it hands the job refuses every audio read, so nothing is read, hashed or copied (no 76 GB pass, #246), and the audio kind is off.
- **Joining.** `StickHost::identify_grid` joins a stick track to a library track by the ADR-047 ladder at `Definitive` only, never artist and title alone. There is no `PioneerLocation` fact. A track it cannot join is `NotIdentified`: settled, no failure.
- **Evidence gate** (`backfill::plan`). A grid is written only when
  - (a) the library's live rekordbox grid equals the stick's at the stored precision, which shows this copy produced it (`FinerPrecision`); or
  - (b) the track has no grid at all and the stick file is ADR-066-probable (headers only; checked by identify, so a track that is not is `NotIdentified`) (`New`).

  Everything else is listed and left alone: another rekordbox grid or one of another source (`Differs`), copies that disagree (`Conflict`), a variable tempo (`NowVariable`, no retract), no grid on the stick (`NoGridOnStick`). Only grids are written: no BPM, key, cue, metadata, energy or playlist.
- **A dry-run report**: `--dry-run --report FILE` runs the same job with nothing written (not the hashing plan) and writes one row per track: artist, title, the case, the old and new grid (BPM to 4 decimals, first downbeat ms, precision), the largest beat drift in ms over the track, whether a user's grid exists, the cues on beats with the largest shift, and (#250, bar phase (a), a measurement) the beat base shift: for a track the import counts as the same grid, how many beats the stick numbers its beats from the shown grid (`BeatGrid::beat_base_shift`), which a write (an upgrade; an unchanged track is not written) would move every user `CueOnBeat` by, with the count of those cues (unknown, never zero, from a library that predates the count). The same rows ride the `ImportReport` (`grid_rows`); `words::render` adds a count line per case and a `Beat base:` total.
- **Idempotent.** A second run is `Unchanged` and writes nothing.
- **Decisions:**
  - A user's grid is listed and **not upgraded** until the source tiers of ADR-063 R1 exist. There are no tiers today: the shown grid is the latest surviving one (ADR-059 §5), so asserting the stick's exact grid over a user's nudge would hide the user's edit. The backfill decides with the grid the library really shows (the import's three-way rule): a shown grid that is not rekordbox's gives `Differs` (or `Unchanged` when it equals the stick's), and nothing is written. A user edit of a legacy grid stays legacy (§3).
  - **One order everywhere: assert, then retract.** `FinerPrecision` (and every grid replacement) asserts the new grid first and retracts the superseded one after, so a run cut between the two leaves the new grid shown and the track found by the re-run, probable file or not. The grids-only re-read finishes such a run: on `Unchanged` of an exact rekordbox grid it retracts every other grid the rekordbox source still has live, whatever its method, bar or rebuild (`TrackInfo::rekordbox_grids`, from the projection's `live_grids_by`). A second run sends retracts that find nothing; the log does not grow. A superseded grid that equals the one just written is never retracted (a retract cancels every equal assertion of the source).
  - A precision upgrade replaces only rekordbox's own shown grid (`beat_grid_by == Rekordbox`): a user's grid that merely equals it is listed (`Differs`) and a normal import leaves it as it was.
  - **The wire.** `Selection.mode` is `Import(kinds)` or `GridsOnly`; an import writes `kinds` as ever, a grids-only selection writes `"mode":"grids_only"` and `kinds` with every flag off. **Residual risk:** a node that predates the mode ignores `mode` and applies those kinds: no audio, cues, playlists, energy or metadata, but BPM, key and the beat grid, ungated (an old node has no evidence gate). The mitigation is that no sender exists: the CLI runs the re-read itself against the node's library (it sends no selection to a node) and the console has no grids-only control; a node job started with it runs on `mdma-usb` of this version. A capability advertisement would be needed before a console button.
  - **One round of cue churn.** The first import after an upgrade rewrites the grid (`rewrites_grid`), so claimed cues and incoming cues are compared by raw position (`states_claim`): the cues are restated once, and the next import is `Unchanged`. The grids-only re-read leaves cues alone and reports how far they move.
  - Declined tracks are listed by re-reading the stick, not by storing a fact about them.
  - A `CueOnBeat` may move by up to about 10 ms when the grid gets exact. That is a correction: the cue stays on its beat, and the beat is now where rekordbox has it. The report shows the largest move; nothing asks per track.

## 8. Alternatives considered

- **A period in ns instead of nBPM.** Rejected: a period is not what rekordbox, the library or a DJ states; tempo is, and ×2/÷2 and the filters work on tempo. A period would round every tempo shown.
- **An exact rational (numerator and denominator).** Rejected: more precision than any input has, a larger wire value, and the rational comparison above already needs only integers.
- **The PQTZ list verbatim.** Rejected as the stored form: a 400-beat list per track, an edit would have to move every beat, and bars, phrases and cues are lattice operations. Kept as the *evidence* the lattice is fitted to and checked against.
- **Whole ms with a finer tempo only.** Rejected: a constant tempo and a whole-ms anchor cannot reproduce every beat (the second loss above).
- **A tolerance in place of the exact rule (the 5 ms).** Rejected: it declines too much (drift beyond 5 ms) and accepts too much (a beat 5 ms off the ms the CDJ shows).
- **`Fine` for XML grids.** Rejected: the backfill and the reports would take hundredths for exact.

## 9. Test plan

- **`music_primitives`:**
  - `NanoBpm`: legacy conversion exact, rounding half up, range, wire as a bare number.
  - `BeatGrid`: the legacy arithmetic as a reference implementation (property); every existing property (snapping, steps, lines, bars, phrases, cues); a nudge on a ns anchor moves every `beat_ms` by exactly Δ; same lattice in fine units; the extremes of every computation (`beat_ms`, `beat_frame`, the beat search) fit or saturate by rule.
  - `fit_beats`: a rounded and a floored lattice of any anchor and tempo, up to 2 000 beats, and a 19 500-beat mix, is constant and reproduced; a real lattice (a thousand times finer than the units, 120–175 BPM, rounded and floored) up to 2 000 beats, and fixed cases of 20 000 and 30 000 beats; the 932-beat half-ms anchor is a named regression; a tempo step and a jump of 2 ms or more are variable; a fit never moves a beat; the stated tempo and a whole-ms anchor win when they are feasible; the canonical form is stable when fed back in, from any beat number.
- **`music_facts`:** a legacy line round-trips byte-identically (property); a fine grid's legacy fields are its rounding (property); the fine fields win; an edit keeps the precision of the grid it edits (property, through a write and a read); the wire example above.
- **`library_projection`:** a log of legacy and fine facts folds; `precision` of the shown and the rekordbox grid.
- **`pioneer_import`:** Understanding (the 362 intervals of the real file, kept as a fixture; `MDMA_UNDERSTANDING_DAT` checks it against the file) is constant and reproduced beat by beat, at a tempo that rounds to 81.22 and is not 81.22 itself; its canonical form is stable; a constant-tempo set stays constant; a stick generated as rekordbox rounds or floors it is constant; a beat 2 ms off is variable.
- **`rekordbox_xml`:** the classification by the exact rule: a single anchor, several anchors, a Bpm, Metro or Battito break, a millisecond of drift, and anchors generated from Understanding's real 81.2166 BPM (variable for an XML).
- **`rekordbox_roundtrip`:** an XML grid is legacy and has every anchor on its ms, a stick grid is fine.
- **`rekordbox_import`:** copies that reproduce each other's beats are one grid, XML copies with one and several anchors on one legacy lattice included; a deviation names the `PQTZ` beat and only an off-grid one has an offset.
- **`mdma-console`:** an edit's `expect` compares in fine units; a legacy-only `expect` against a fine grid is a 409 and sends nothing.

## Consequences

- Understanding classifies as constant and every one of its 363 beats is at the ms rekordbox has it. Many "variable tempo" tracks in #247 become constant grids.
- A grid is two numbers more on the wire; old readers still see the rounding.
- A stick import of a legacy rekordbox grid upgrades it once (`FinerPrecision`, S3); `--grids-only` does that for the library without reading any audio. `precision()` says which grids are still legacy.
- The beat arithmetic is `i128` and exact, so a long track does not drift.
