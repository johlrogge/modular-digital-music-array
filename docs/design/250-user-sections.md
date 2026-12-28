# #250: your own phrase sections (Ludwig 1713)

Designed by the architect on 2026-12-28. Joakim OK'd it for v0.70.0 (Ludwig 1718), filed as #305: bars; a phrase runs until the next one starts or the track ends, so pushing a phrase's end pushes the next phrase's start, and there is no end marker; unnamed starts allowed; lines from beat 1 before the first section.

## What Joakim's words map to
- **"Pad where we start 32 beat counts from"** is the phrase anchor fix (`250-phrase-anchor.md`, rule A): the count starts at rekordbox's bar 1, even before 0 ms. After it, beats, bars and the count start all agree with rekordbox. Nothing else is needed for that.
- **"Mark the first beat in the first phrase"** is the existing `p`: the cursor's beat becomes beat 1, and no beat moves.
- **"Push the tail when the next phrase starts a few beats off"** is new: user sections, below. Gloria's six cues that sit 4 bars off a 16-bar line are the case.

## Design
- **The fact:** one `Structure(Sections)` per track, the user's. It is an ordered, non-empty map from a lattice index to an optional block (Intro, Buildup, Breakdown, Drop, Main, Break, Outro; none is an unnamed phrase start). Overlaps and disorder can't be represented. Sections follow their beats like `CueOnBeat`, and join the one editor history, so `u` undoes them.
- **Lines:** before the first section, every 16 bars from beat 1 (`p`). From each section start, a line every 16 bars until the next start. `phrases_ms` keeps its meaning, so the overview, the zoomed view, `h`/`l` and the deck's PgUp/PgDn follow with no JS change. Bars, beats, the metronome and exports stay on the one lattice.
- **Keys (editor):**
  - `r` + letter names a section at the cursor's bar: `i` Intro, `u` Buildup, `k` Breakdown, `d` Drop, `m` Main, `b` Break, `o` Outro.
  - `>` / `<` push or pull the end of the cursor's phrase by a bar; a count multiplies (`4>`). If that end is a lattice line, an unnamed start is made there. Later sections stay where they are.
  - `dr` deletes the cursor's section.
- **Drawing:** the label at the top of its phrase line in the zoomed view, and in the overview strips where it fits.
- **Console:** `POST /api/tracks/{hash}/sections` with `{"op":"set"|"tail"|"delete", …, "expect", "seen"}`. The timeline and every `/grid`, `/cue` and `/sections` reply carry `sections: [{at_ms, block, label}]`. Replies: 200, 409 `grid_changed`/`sections_changed`, 422 `no_grid`/`no_section_here`/`would_cross`.
- **A merge** doesn't carry sections (the survivor's grid may differ, #242).

## Slices
| Slice | What | Size |
|---|---|---|
| R1 (Rust) | fact, lines, fold and history, set and delete, IPC, services, `/sections`, timeline | 2-3 d |
| J1 (JS, parallel with R1) | `r`+letter, `dr`, labels, help | 1 d |
| R2 (Rust) | push the tail | ½ d |
| J2 (JS) | `<` / `>` with counts | ¼ d |

R1 runs after C4 S1 and the phrase anchor fix, because Rust builds go one at a time and it touches the same replies. First visible on stage2: on Gloria, after the anchor fix, `rd` at beat 272 brings the cue at 336 onto a line.

**Left out:** a per-track phrase size (32 bars), section jumps apart from phrase jumps, colours by block, cues from structure, exporting sections, anything from rekordbox, and a revert key for sections.

## Risks
- The index base (#304) moves sections as it moves cues.
- After `b`, a start can sit off the bar lines. It stays on its sound and is drawn where it is.
- ADR-067 §5 says lengthening a block shifts every later one; this design moves only the boundary (decision 2).

## Decisions for Joakim
1. Push step: bars (recommended), or beats (needs variable meter).
2. A push moves only the next start (recommended), or every later section too.
3. Unnamed starts allowed (recommended), or every start names a block.
4. Before the first section: the lattice from beat 1, `p` (recommended), or counted back from the first section.
