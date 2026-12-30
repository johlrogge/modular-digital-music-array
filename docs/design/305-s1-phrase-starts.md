# #305 S1: your own phrase starts (`>`/`<`, lines, `u`)

Plan for v0.70.0, from the architect (2026-12-29). Waiting for Joakim's OK. Later slices: naming sections (`r`+letter, `dr`), blocks, labels, export.

## What you get

In the editor, `>` and `<` push or pull the end of the cursor's phrase by one bar; a count multiplies (`4>`). The end is the next phrase start: if it is one you made, it moves; if it is a 16-bar line, a start is made there plus or minus the bars. A phrase runs until the next start or the track's end, with no end marker (1718). Lines: every 16 bars from bar 1 (`p`/`tp`) up to the first start, then every 16 bars from each start until the next. `h`/`l`, the zoomed view, the overview and the deck's PgUp/PgDn follow the new lines. `u`/`U` undo and redo a push, in the one editor history with grid and cue edits.

## How

- **Fact:** one `Sections` fact per track, written as yours: an ordered, non-empty map from beat (a lattice index) to a section, unnamed in S1. It is written whole, and the latest live one shows; "no starts" retracts it. A start sits on its beat as a cue does, so a nudge moves it; `p`/`tp` move only bar 1. Merges don't carry it, rekordbox imports never touch it, and it isn't exported.
- **One rule for lines:** `BeatGrid::phrases` takes a `Phrasing` (16 bars plus the starts); with no starts it gives exactly today's lines.
- **Projection, IPC, console:** a new edit request with compare-and-set on the grid and the starts (409 when either changed). Refusals: crossing the next start or the track's end, and pushing the last phrase, which runs to the end, are 422s. Every timeline, grid and cue reply carries `sections`, and `phrases_ms` comes from them.
- **Deploy:** library, gateway (it re-encodes library replies) and console.
- **ADR:** amends ADR-067 §5 and ADR-059 §3/§6.

## Built as

- **R (Rust, about 1.5 days):** primitives, fact, projection, IPC, services, console API, with the tests.
- **J (JS, about half a day, in parallel):** the keys, requests, replies and toasts, tested against canned replies.
- Then a review of each, and the full gate on the tip.

## Done-check on Gloria, stage2

1. With the cursor in the phrase at 1:28.6, press `4>`. Expected:
   - a line at 2:05.5, on the cue at beat 272;
   - the next line at 2:35.1, on the cue at 336;
   - the 1:58.2 line gone;
   - `l` and the deck's PgDn both land on 2:35.1.
2. Press `u`: it's back as before. Press `U`: the push is back. A reload keeps it.
3. A `Sections` line is in stage2's fact log.

## Decisions (recommended first)

1. Pushing onto or past the next start is refused, rather than merging the two or pushing the next one along.
2. A start pulled back onto where a 16-bar line would be anyway stays a start.
3. Y and grid revert leave the starts; #314 decides for the grid and the starts together.
4. Exporting the starts to the stick comes later.

## Joakim's answers (Ludwig 1849, 2026-12-29)

1. Build it.
2. "How can something be pushing onto the next phrases start? By definition a phrase ends where the next start or the track ends." So `>` moves the next start, and the only refusal is moving it onto or past the start after it (that phrase would vanish) or past the track's end. Say it in those words in the toast.
3. A start pulled onto a 16-bar line stays a start.
4. Y and grid revert leave the starts; #314 decides both.
5. Starts aren't exported: "the starts are just markers onto which you can attach cue points that will be exported to a stick. The phrases are music structure, and the different phrase types will color the background differently." (Phrase types and colours come with naming, a later slice.)

## The model (Joakim, Ludwig 1854 and 1855, 2026-12-29)

This replaces the line rule written while building ("a whole phrase fits", pinning the cursor's phrase start, bar 1 as a line), and the plan's "`>` makes a start at a 16-bar line".

- **Your phrase starts are the real phrases.** A phrase runs from its start to the next start or the track's end. The bars before the first start are undefined. Bar 1 (beat 1, `p`) has nothing to do with phrases: a phrase can start on any bar.
- **Each start has a type**, required: Intro, Buildup, Breakdown, Drop, Main, Break or Outro. Colours belong to the type and are the page's, not stored. Wire `{"t":"Sections","v":[{"beat":272,"kind":"drop"},…]}`. The editor's letters may still change; the names would not.
- **Guides** (`phrases_ms`): one line at each start, then every 16 bars from it until the next start; before the first start, every 16 bars from bar 1. A guide that falls on a start is that start. They are only visual guides: nothing refuses because of them. With no starts they are today's lines.
- **Edits** (`EditSections`, compare-and-set on the grid and the starts):
  - `place`: a start of a type on the bar that holds the cursor (its first beat); a start already on that bar takes the type.
  - `remove`: the start of the cursor's phrase goes; before the first start, 422 `no_phrase`.
  - `tail` (`>`/`<`, a count multiplies): the next start after the cursor moves by the bars. Refused with 422 `would_cross` only when it would land on or past the start after it, on or before the start before it, or out of the track; with no next start, 422 `no_next_start`; on a track of unknown length, 422 `no_length`.
- **Gloria done-check:** a Drop at beat 272 and one at 336 put guides at 0, 29 538, 59 077, 88 615 and 118 154 ms (bar 1's, the one at 256 stays), then at 125 538 (272), 155 077 (336) and 184 615 ms.
