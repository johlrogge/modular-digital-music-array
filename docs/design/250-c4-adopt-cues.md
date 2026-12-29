# #250 C4: rekordbox's cues become yours (design, Ludwig 1688)

Designed by the architect on 2026-12-28. Joakim's answers (Ludwig 1701) are below; S1 and S3 are being built.

## Joakim's answers (Ludwig 1701)
1. Per track now, bulk later. MDMA's cues are what is exported to the stick and to rekordbox; importing rekordbox's later changes can come later.
2. Offered by a key or a button; opening a track writes nothing.
3. A re-import leaves an adopted track's cues as they are, and reports it.
4. **A revert key** that drops my cue edits, not only undo: see "Revert" below.
5. Build it.

## Why
`dB` on Gloria fails because B is rekordbox's cue. ADR-059 §3 says another source's cue is not the user's to delete. Joakim (1688): "adopt the rekordbox cues on import and backfill so that the editor only shows mdma's data but the history shows it's origin from rekordbox. We can offer that when the editor opens a track."

## Design
- **Adoption is one write.** Every cue that shows and isn't the user's is copied as a user `CueOnBeat` on the nearest beat of the shown grid. It gets the new `offset_ms` field (ADR-067 §3's promised off-beat offset), so its position is exact. A `CuesAdopted { from: Rekordbox }` marker is written as the user's in the same batch.
- **One owner.** `library_projection` derives `CueOwner { Imported | Yours { adopted } }`. With the marker live, only the user's cues show, so a cue deleted after adoption never comes back.
- **Nothing moves.** An adoption shows the same cues before and after it, so no CDJ or XML export changes. A test asserts this invariant.
- **Provenance.**
  - Rekordbox's claims stay in the log as the record of origin: tool, version and stamp.
  - The marker names the origin and when it was adopted. The editor shows "cues: yours, from rekordbox · 28 Dec".
  - Which stick is not recorded: no fact holds it today.
- **Undo.** The adoption is one state of the editor's history: `u` brings rekordbox's cues back.
- **Revert.** "Back to rekordbox's cues" returns the user's cues to the editor state just before the adoption (the history holds it) and retracts the marker, so rekordbox's cues show again; the grid stays as it is. The copies and every cue edit since go; a cue the user set before the adoption is there again, also one deleted since. It is itself a state of the editor's history (ADR-059 §3). Console: `POST …/cue {"op":"revert","seen":[…]}`, 200 `{grid, cues, cue_owner}`, 409 `cue_changed`, 422 `not_adopted`. The editor gives it a key (S3) with a confirm, since it drops edits.
- **Re-import.** An import doesn't restate cue claims on an adopted track, and reports "kept MDMA cues". This closes ADR-067's open question 4. It is a named exception to ADR-063 §4.4.
- **Backfill.**
  - Recommended: per track, offered when the editor opens a track whose cues are imported.
  - Optional: a CLI bulk command, `mdma library adopt-cues --dry-run --report`, that Joakim runs after the update.
  - No startup migration: it would write the user's facts without the user.

## Slices
| Slice | What | Size |
|---|---|---|
| S1 (Rust) | fact, projection, planner, IPC, both services, console routes `{"op":"adopt"}` and `{"op":"revert"}` | 2-3 d |
| S2 (Rust) | a re-import leaves adopted tracks alone | ½-1 d |
| S3 (JS) | the offer, the revert key, the readout, the wording of a refused delete | 1 d, parallel with S1 |
| S4 (optional) | the bulk CLI command | 1 d |

## Contract
- `GET /api/tracks/{hash}/timeline` and every `/grid` and `/cue` reply carry `cue_owner`. It is `{"by":"imported"}`, `{"by":"user"}`, or `{"by":"user","from":"rekordbox","at_ms":…}`, where `at_ms` is the adoption time as an integer of Unix epoch milliseconds (UTC).
- `POST …/cue {"op":"adopt","seen":[…]}` answers:
  - 200 `{grid, cues, cue_owner}`;
  - 409 `cue_changed`;
  - 422 `nothing_to_adopt`, `no_grid`, or `not_rekordbox` when a cue to adopt is not claimed by rekordbox (an older import, a script): `from` is the claimant of the copied cues, so only rekordbox's are adopted.
- `POST …/cue {"op":"revert","seen":[…]}` answers 200 `{grid, cues, cue_owner}`, 409 `cue_changed`, or 422 `not_adopted`.

## Risks
- **Loop ends:** a rekordbox loop that isn't a whole number of beats may move its end by about 1 ms. Checked on stage2; a `loop_end_offset_ms` field is added if it does.
- **Beat base shift (#304):** a rekordbox grid write with another index base moves every `CueOnBeat` by whole beats. It is needed before any bulk adoption.
- **Mixed versions:** the Mac CLI, gated with production.

The full ADR amendment texts (ADR-059 §3 and §5, ADR-067 §3 and §9, ADR-063 §4.4) are in the architect's report and go into the ADRs with S1.
