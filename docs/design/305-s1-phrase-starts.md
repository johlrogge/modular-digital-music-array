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

## The line rule, made precise (2026-12-29, found while building)

"Every 16 bars from beat 1 up to the first start" alone would leave a short phrase behind a push: on Gloria, a start at beat 272 would keep the line at 256, leaving a 4-bar phrase. Following 1718 ("pushing a phrase's end means pushing the following phrase's start"), the rule is:
- lines go every 16 bars from the previous start (or bar 1);
- a lattice line is kept only if a whole 16-bar phrase fits before the next start; a shorter remainder joins the phrase before it, so the pushed phrase gets longer;
- a push or pull also pins the cursor's own phrase start, so pulling a phrase's end keeps that phrase where it starts. That's two starts in one edit, and one `u`.
