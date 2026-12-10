# ADR-062: Relative filters and the playlist insertion cursor

## Status

Accepted, 2026-12-10 (Joakim).

- **Number:** 062. ROADMAP Priority 20 reserves ADR-058 (metadata edits), ADR-059 (musical time), ADR-060 (virtual CDJ) and ADR-061 (track structure), so this record takes the next free number after them.
- **Amends:** ADR-029: the BPM field of the filter sheet becomes centre ± tolerance; saved BPM ranges are migrated; the key and BPM filters gain a relative mode in the `workbench-lib` view (see its amendment of 2026-12-10).
- **Builds on:**
  - ADR-027: `EditOp::Insert { at }`, `Applied`/`Conflict`, undo as revert to `previous`, §10 and its 2026-11-17 amendment (queueing appends).
  - ADR-029: per-view narrowing, `narrowedView`, the key reach (`steps`, `shape`, `jump`), one matcher in `library_search`.
  - ADR-040 §1 and §3: domain rules computed on the server; golden fixtures where JS still writes server grammar.
  - ADR-030: `library_search` is shared by the console and the CLI's local search.

## Context

- **BPM filters are ranges today.** The sheet asks for low and high (`120..130`). A DJ thinks "around 128, give or take": the centre is the track you come from, the width is how far you are willing to pitch.
- **Percent tolerance is already implemented.** `library_search::parse_bpm_query` accepts `128+-2%`, `128+2%` and `128-2%`, and turns the percent into an absolute tolerance around the centre in fixed point (`Micros`, `BpmTolerance::around`). The result is a plain `NumericQuery::Tolerance`, so the matcher is unchanged.
- **The key filter is already a reach** (ADR-029 amendment 2026-11-18): `8A+-1`, `8A+-2d`, `8A+-1,+7`, written by the browser's `keyReach(...)` and parsed into `KeyQuery::Steps { centre, reach, shape, jumps }`. Joakim finds the console's "mixes well" reach works really well.
- **The workbench builds sets by hand.** The library pane is on one side and the playlist pane on the other. Adding a track today appends it; building a set in the middle means adding and then moving.
- **The filter the DJ wants in the workbench depends on where in the set they are:** "tracks that fit between these two", not a fixed BPM and key. Today they read the neighbours' BPM and key and type them into the sheet, again for every gap.
- **Up next is not a set.** Queueing always appends after Up next (ADR-027 §10 and its amendment). This decision does not change that.

## Decision

### 1. BPM is centre ± tolerance

1. **The sheet's BPM field is a centre and a tolerance**, in bpm or percent, default ±5 bpm. The sheet writes `128+-5` or `128+-2%`.
2. **Percent is resolved to an absolute tolerance at the client/API boundary** by `parse_bpm_query`, as today. The library only ever sees a `NumericQuery`.
3. **Ranges stay accepted** in the CLI and the API (`120..130` and the other `parse_numeric_query` forms). Only the sheet stops offering them.
4. **Saved filters are migrated once** (sessionStorage `mdma-f.v2` → `mdma-f.v3`): a closed range `lo..hi` becomes centre `(lo+hi)/2`, tolerance `(hi-lo)/2` bpm; an exact value becomes that centre ± 0; any other form is kept as its raw string: still sent, shown as a removable chip, and the sheet offers to replace it. Nothing is silently dropped.

### 2. The playlist insertion cursor follows the selection

1. **The cursor is a gap in the playlist:** an index `0..=len` into the snapshot's `entries` (ADR-027 §2.3). Gap `i` is "after entry `i-1`, before entry `i`". It is workbench state in the browser, per open playlist, not stored on the node.
2. **It follows the selection and focus;** there is no separate cursor gesture.
   - With a track selected, the cursor is after it.
   - Moving up one step from the first track places the cursor *before the first track* (gap 0), shown as a marker above the first row; moving down from there selects the first track again.
   - With nothing selected (a freshly opened playlist), the cursor is at the end (gap `len`), so the default behaves as append. An empty playlist has gap 0.
3. **Adding a track inserts at the cursor:** `EditOp::Insert { at: gap, hashes, duplicates }` (ADR-027 §3). The duplicates rule is unchanged (Skip by default, Keep for "Add again").
4. **After an insert the cursor moves past what was inserted,** so a set is built by chaining adds. The new gap is `gap + (len_after - len_before)` from the `Applied` snapshot; skipped duplicates do not move it. The selection moves to the last inserted entry, so "cursor after selection" still holds.
5. **While the playlist pane is narrowed** (view `workbench-pl`, ADR-029), the cursor still follows the selection but is stored as a gap in the *full* playlist. Selecting a visible row whose full index is `j` puts the cursor at `j+1`; moving up from the first visible row puts it at that row's full index `j`. Inserts go to the stored full-playlist gap; the inserted track may then be hidden by the narrowing, and the console says "added (hidden by the filter)" rather than clearing the narrowing. The neighbours (§3) are always the full-playlist entries at `gap-1` and `gap`, because the set plays the full playlist.
6. **Other writers and undo.** A `Conflict` (409, ADR-027 §5.1) or a reload brings a new snapshot: the cursor is clamped to `0..=len` and the selection is kept by index. It is not re-found by hash, because a playlist may hold the same hash twice. Undo (a revert to `previous`) restores the cursor saved with that undo entry; redo restores the one after it.
7. **The rule lives in a pure JS module** (`cursorLogic.js`, ADR-040 §4), tested in Deno: selection → gap, visible-to-full mapping, advance after insert, clamping, undo.
8. **Queue semantics are unchanged.** Up next has no cursor; "Queue" always appends after Up next and never clears or replaces (ADR-027 §10).

### 3. Relative filters: centreless, resolved from the cursor's neighbours

1. **A relative filter is a filter without a centre;** its centre comes from the neighbours of the cursor (§2.5). Centreless grammar:
   - BPM: `+-5`, `+-2%` (and the directional `+5`, `-5`, `+2%`, `-2%`);
   - key: `+-1`, `+-2d`, `+-1,+7`: the existing reach, shape and jumps of `KeyQuery::Steps` without the centre.
2. **The model in `library_search`:**
   - **`KeyReach { reach, shape, jumps }`** is extracted from `KeyQuery::Steps`, which becomes `Steps { centre: Key, reach: KeyReach }`. `KeyReach::around(centre) -> KeyQuery` is the one way to give a reach a centre. String forms are unchanged: `8A+-2d,+7` = centre `8A` + reach `+-2d,+7`.
   - **The centreless BPM is the existing `BpmTolerance`;** `BpmTolerance::around(centre)` is reused, not copied.
   - **`KeyQuery::All(Vec<KeyQuery>)`:** a key matches when every operand matches. Grammar: `&` between at least two `Steps` or `Span` operands (`8A+-1&9A+-1`); no nesting, no `All` of one. It travels as a string like every `KeyQuery`; an older node fails to parse it and answers an error, never silently ignoring the second operand. Library, gateway and console are therefore deployed in lockstep (the gateway decodes the string too, ADR-027 §9.1).
   - **Centreless parsing** has its own entry points, `parse_relative_bpm` and `parse_key_reach`, so `+5` is never ambiguous in the absolute grammars.
   - **`resolve(relative, neighbours) -> Resolution`** is pure: input the relative BPM and key filters (each optional) and one or two `Neighbour { bpm: Option<Bpm>, key: Option<Key> }`; output `Resolution { bpm: Option<BpmQuery>, key: Option<KeyQuery>, dropped: Vec<Dropped> }`, `Dropped { dimension, reason, track }`.
3. **BPM resolution.** Two neighbours: **always the midpoint of their two BPMs ± the tolerance** (Joakim: "always use midpoint with tolerance"), computed exactly in `Micros`; a percent tolerance is a percent of the midpoint (`126.00` and `127.01` with `+-5` → `126.505+-5`). One neighbour (cursor at the start or end): that neighbour's BPM ± the tolerance.
4. **Key resolution.** Two neighbours: the key must mix with both: `KeyQuery::All[reach.around(kA), reach.around(kB)]`, with the reach set in the sheet (default: the console's "mixes well" reach); equal keys reduce to one operand. One neighbour: `reach.around(k)`. An empty result is shown honestly ("No tracks mix with both 8A and 3B at ±1; widen the key reach."); the reach is never widened automatically.
5. **Missing data.** A neighbour without a BPM drops the BPM dimension, one without a key drops the key dimension, each reported with the neighbour and reason (`no_bpm`, `no_key`). An unknown or unresolved neighbour hash counts as having neither. With two neighbours, one missing value drops the dimension; the other neighbour alone is not used, since that would silently ignore one side of the transition. With no neighbours (an empty playlist), every relative dimension is dropped (`no_reference_tracks`). A dropped dimension does not filter; the chip says it is dropped and why.
6. **Resolution happens on the server (ADR-040 §1).** The console sends the centreless filters with the neighbours: `GET /api/library/match?bpm=%2B-5&key=%2B-1&near=<hash>[,<hash>]` (`+` and `&` percent-encoded; the browser uses `URLSearchParams`). The console server reads the neighbour tracks in one read, calls `library_search::resolve`, then runs the usual search. The response gains `resolved: { bpm: "126.505+-5" | null, key: "8A+-1&9A+-1" | null, dropped: [{ dimension, reason, track }] }`, present exactly when `near` was sent; the chips show the real window from it, and the browser computes no midpoint and composes no key query. A relative filter without `near` is 400; more than two `near` hashes is 400; `near=` (empty) is allowed and drops every relative dimension.
7. **Live.** In the workbench the library pane re-queries when the cursor moves or the playlist changes (an edit, a revert, a 409 snapshot), through `narrowedView`'s debounce and stale-reply guard (ADR-029 §1). Answers are cached per request string, which includes `near`.
8. **Where relative filters exist:** only in the `workbench-lib` view, where each of BPM and key is Fixed or From cursor. Other views keep fixed filters only.

### 4. Not now

- Half and double time (matching 64 or 256 to 128).
- Energy steps relative to the neighbours.
- Relative filters outside the workbench (for example relative to now playing, or the end of Up next).

## Alternatives considered

- **BPM as the intersection of two windows (A ± t ∩ B ± t).** Rejected in favour of the midpoint: the intersection narrows as the neighbours diverge and is empty once `|A − B| > 2t`, exactly when a bridge is needed. The midpoint always gives a window of the chosen tolerance, centred on the transition.
- **BPM as the union of the two windows.** Rejected: it lists tracks that fit one side only.
- **A key "midpoint" on the wheel.** Rejected: mixing is pairwise, and a halfway key has no meaning across the A/B letters. For key, the intersection (`All`) is right, and an empty result is useful information.
- **Explicit cursor placement** (a marker clicked or dragged independently of the selection). Rejected in favour of following the selection: a second piece of state and gesture, and two places that can disagree.
- **Inserts at a position among the visible rows of a narrowed playlist.** Rejected: the set plays the full playlist.
- **Resolving in the browser.** Rejected under ADR-040: it would duplicate the fixed-point midpoint, the percent rule and the key grammar in JS. The server rule is shared by the console and a future CLI `--near`.
- **Previous neighbour only.** Rejected: inserting in the middle must fit both sides; previous-only is what the end of the playlist gives anyway.
- **Using the other neighbour when one lacks data.** Rejected: it silently ignores one side. Dropping and reporting is honest.
- **A fallback for older nodes** (sending only the first key operand). Rejected: it silently widens the filter. Lockstep deploy, as in ADR-027 §9.4.

## Consequences

- Building a set in the workbench is: select, filter from cursor, add, add, add. The cursor chains and the library pane follows.
- Appending stays the default for a freshly opened playlist.
- `KeyQuery` gains `All` and `KeyQuery::Steps` changes shape internally (`KeyReach`); string forms of existing queries are unchanged.
- Deploy `mdma-library`, `mdma-gateway` and `mdma-console` together for S4/S5. An older node answers an `&` key query with a parse error, shown as "filter unavailable on this node".
- `/api/library/match` gains `near` and `resolved`, pinned by Rust tests and named in `types/api.d.ts`.
- With very different neighbours (120 and 140) the midpoint window (130 ± 5) contains neither: by design, it asks for the bridge.
- Saved BPM ranges change form once; nothing a user saved is lost.
- The cursor is not persisted on the node: closing the workbench forgets it, and two browsers have two cursors.

## Test plan

- **`library_search`** (pure, ADR-056): centreless parse and display round trip (`+-5`, `+5`, `-5`, `+-2%`, `+-1`, `+-2d`, `+-1,+7`) and rejections (empty, `%` on key, `d` on BPM, a centred value in a centreless parser); `KeyReach::around(c)` equals the old parse for every key and every reach the sheet writes; `KeyQuery::All` round trip, `All[a, b].matches(k) == a.matches(k) && b.matches(k)` (proptest), nesting and single-operand rejected; `resolve` table (two neighbours midpoint exact in micros incl. odd hundredths; percent of the midpoint; one neighbour; none → all dropped; missing BPM or key on either side → dropped with track and reason; equal keys reduce to one operand).
- **Golden fixtures (ADR-040 §3):** one fixture of centreless strings as the browser writes them, checked by a Rust and a Deno test; one fixture of `resolved` responses read by Deno.
- **Console API** (Rust, stub library): `near` with two, one, zero hashes; 400 without `near` and for three hashes; unknown neighbour → dropped; `resolved` shape pinned; a resolved search returns the same tracks as the equivalent absolute query.
- **Cursor** (Deno, `cursorLogic.js`): follows the selection, before-first at gap 0, end when nothing is selected; advance counts only what was inserted; narrowed mapping; neighbours from the full playlist; clamped after a 409; undo and redo restore the cursor.
- **Migration** (Deno): `mdma-f.v2` ranges → centre ± tolerance; exact → ±0; other forms kept raw.
- **Insert at:** covered by the ADR-027 contract scenarios; add one for `Insert { at: 0 }` into a non-empty playlist if missing.

## Slices

- **S1 (done, 470936c8):** BPM tolerance in percent in `library_search` (`parse_bpm_query`, `128+-2%`).
- **S2 (in progress):** console sheet: BPM as centre ± tolerance, bpm/percent unit, default ±5, migration to `mdma-f.v3`.
- **S3:** the insertion cursor: `cursorLogic.js` with tests; the workbench inserts with `Insert { at }`; before-first marker; advance after insert; narrowed mapping; undo restores the cursor. No server change.
- **S4:** relative model in `library_search`: `KeyReach`, `KeyQuery::All` with `&`, centreless parsing, `resolve`, golden fixtures. Lockstep deploy.
- **S5:** console relative filters live from the cursor: `near` and `resolved` on `/api/library/match`; sheet Fixed / From cursor per dimension in `workbench-lib` only; chips from `resolved`; the empty-result hint; debounced re-query on cursor or playlist change.
- **S6 (optional):** CLI `--near <hash>[,<hash>]` on `mdma search`, resolved by the same `library_search::resolve`.

## Amendment 2026-12-10: details decided while implementing S5 and #214

Three details the decision above left open. None changes the grammar or the resolution rules.

**Decided.**

- **Every relative dimension dropped, nothing else filtering.** `GET /api/library/match` answers `everything: true` with `tracks: null`, and the catalogue is not fetched. `resolved` is still returned (with its `dropped` entries), so the chips can say why. This is the same answer an unfiltered search gets, plus `resolved`; the browser already reads `tracks: null` as "everything matches".
- **An unresolved playlist line is a neighbour with neither BPM nor key.** The console sends it in `near` as `unresolved:<token>` (the token of the line). The server does not look it up; its facts are never read. It counts as a neighbour, so its dimensions are dropped with `no_bpm` and `no_key` and the chip names its side ("no BPM on the track before"), exactly as for a hash the library does not know (§3.5). The other neighbour alone is still not used.
- **Which neighbour counts is a per-view choice** (#214). The sheet of the `workbench-lib` view shows, whenever any dimension is From cursor, Neighbours = Both (default) | Track before | Track after. The console sends only the chosen neighbour in `near`; the server is unchanged, since it already resolves one neighbour (§3.3, §3.4). A side that does not exist (before the first track, after the last) sends nothing, so the other side does not stand in: with the chosen side missing every relative dimension is dropped with `no_reference_tracks`, and the chip says "no track before the cursor". Chips name the side ("126.505 ±5 BPM around the track before"). The choice is stored with the other filter fields (`mdma-f.v3`, default `both`) and a change re-queries like a cursor move. This replaces the rejection of "Previous neighbour only" under Alternatives: previous-only is still not the default, because inserting in the middle must fit both sides, but when the head is not yet tied to the tail the DJ may ignore one side on purpose.
