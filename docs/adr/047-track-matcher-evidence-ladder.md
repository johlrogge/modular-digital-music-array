# ADR-047: Track matcher evidence ladder

## Status

Accepted, 2026-12-07.

- **Builds on:** ADR-005 (rekordbox roundtrip contract), ADR-032 (Bandcamp playlist sync, the match cache), ADR-034 (rating and energy merge).
- **Found by:** a beta tester's `mdma rekordbox import`, 2026-12-07: tracks with an empty artist did not match.

## Context

- **`track_matcher::match_track` matches a track from outside (rekordbox, Bandcamp) to a library track.** Its callers write playlists, and for rekordbox also the grid, cues, BPM, key and energy, onto what it matched. A wrong match writes onto the wrong track.
- **Before this ADR it required an artist and a title.**
  - A rekordbox track with `Artist=""` was never looked up.
  - MDMA stores a missing artist as no `Artist` fact, and the export writes `Artist=""` for it, so a roundtrip of such a track could not match itself.
  - A library track with no artist could not be found by a named artist either.
- **A title alone is weak evidence.** "Intro" and "Untitled" are titles of many tracks, so matching on a title needs more to confirm it.

## Decision

1. **ISRC.** One hit is `Definitive(Isrc)`; several are `Ambiguous(Isrc)`; none falls through.
2. **Artist + title** (normalised: lowercase, trimmed, whitespace collapsed).
   - One candidate within ±2 s (or whose library duration is unknown) is `Definitive(ArtistTitleDuration)`.
   - Several such candidates are `Ambiguous`.
   - One candidate whose known duration is outside tolerance is `Weak` (probably another version).
   - No source duration and one candidate is `Definitive(ArtistTitleOnly)`.
3. **Title only.** Used when the source has no artist (empty or whitespace), or when step 2 finds nothing and the library has tracks with no artist and exactly this normalised title.
   - Because a title alone is weak evidence, the duration must confirm it: **both durations known and within ±2 s.**
   - One such track is `Definitive(TitleDuration)`; several are `Ambiguous`; otherwise `NoMatch(NoTrackWithTitle)`, or `NoMatch(NoDurationToConfirmTitle)` when a duration is unknown.
   - Title-only matching **never yields `Weak`**, and never matches a library track of unknown duration. Candidates with known durations, none within tolerance, are `NoMatch(NoTrackWithTitle)`: an ambiguous result is written by some callers (ADR-032), and a duration that disagrees is evidence against a title-only match.
   - When the source names an artist, title-only matching considers only library tracks with no artist. A track by a different artist is never matched.
4. **An empty title** is `NoMatch(NoArtistOrTitle)`.
5. **Where it lives.** The rule is in `track_matcher::match_track`. `TrackLookup` implementations only fetch data and contain no matching policy:
   - `find_by_artist_title(artist, title)`: an empty `artist` is a wildcard, "any artist".
   - `find_artistless_by_title(title)`: the library tracks with no artist and this exact title.

## Amendment 2026-12-08: artist+title words and duration

- **Found by:** a beta tester's `mdma rekordbox import` missed tracks that are in the library, in two patterns.
  - The artist and the title are split at a different place. rekordbox has "Soulectro Music - A.K.D" / "Purifying Release"; Bandcamp gave "Soulectro Music" / "A.K.D - Purifying Release". The text "artist - title" is the same.
  - A file name is the title and there is no artist: "Slimmah-Sound_-Danny-Red-It_s-Your-Choice" (214 s) against "Slimmah Sound, Danny Red" / "It's Your  Choice" (3:34).
- **One more rung, after all of the above, used only when they find nothing** (`NoMatch`; a `Weak` or `Ambiguous` result is kept as it is).
  1. "artist title" is normalised on both sides into one word sequence (`track_matcher::words`): `normalize` (lowercase, whitespace collapsed), then split at everything that is not a letter or a digit. `-`, `_`, `–`, `'` and other punctuation are separators, so `It_s` and `It's` are both `it s`.
  2. A library track matches when its word sequence **equals** the source's, whole sequence, never a substring. "Dub" and "Time" do not match "Dub Time".
  3. Both durations must be known and within ±2 s. One track is `Definitive(WordsDuration)`; several are `Ambiguous(WordsWithinTolerance)`; none is the `NoMatch` of the earlier rungs.
  4. Never `Weak`, as for title-only: a duration that disagrees is evidence against.
- **One rule.** The file-name case is not special: an empty artist and a title holding everything give the same word sequence.
- **Where it lives.** The rule is `track_matcher::match_track`; `TrackLookup::find_by_words(words)` is data only. `LibraryTrackLookup` searches every text field for the longest word, then keeps the tracks whose own `words` are equal.
- **The report** says "matched by artist+title words and duration" (`MatchConfidence` display) and, for several, "N candidates match artist+title words and duration (within 2 s)".

## Consequences

- A rekordbox track with no artist matches by title and duration, and the report says why when it does not.
- A fallback match is never `Weak`, so it never writes grids, cues or ratings to a track whose duration disagrees.
- Every implementation of `TrackLookup` supplies both methods (`LibraryTrackLookup`, the test fakes). `LibraryTrackLookup` fetches title-only results once per title for its lifetime.
