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

## Consequences

- A rekordbox track with no artist matches by title and duration, and the report says why when it does not.
- A fallback match is never `Weak`, so it never writes grids, cues or ratings to a track whose duration disagrees.
- Every implementation of `TrackLookup` supplies both methods (`LibraryTrackLookup`, the test fakes). `LibraryTrackLookup` fetches title-only results once per title for its lifetime.
