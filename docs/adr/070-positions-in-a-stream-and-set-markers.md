# ADR-070: Positions in a stream, and set markers

## Status

Proposed, 2026-12-21. The model and the three decisions in §6 are Joakim's (2026-12-05); the mechanics are a proposal. Nothing is implemented.

- **Builds on:**
  - ADR-039 (recordings: `RecordingId`, `Subject`), ADR-044 (capture produces recordings);
  - ADR-035 and ADR-063 (service facts and per-source claims as attributes), ADR-001 (acid is the sole writer);
  - ADR-036 and ADR-054 (waveform and display profiles), ADR-059 (musical time);
  - ADR-067 (phrases and blocks on beats, in the grid editor).
- **Relates to:** the stainless-facts sub-entity request (read by parent, aggregate into the parent, lifecycle follows the parent), filed upstream by Joakim.

## Context

- **Recordings need chapters.** A recording of a night holds several sets by several DJs. Joakim wants markers for when a set starts and ends, who plays, and a setlist to skip back and forth in.
- **Tracks need the same thing.** ADR-067 §5 stores phrases as beats in a track's grid. The same idea, "this place in the audio is a drop", applies to a stream that has no grid.
- **One idea, not two.** Recording-only "chapters" would duplicate what tracks need. A position in any audio stream can be a subject of its own, with facts that say what it is.

## Decision

### 1. A position is a subject

- **A position** is a place in one audio stream. Its subject is keyed by the stream: the `AudioHash` (ADR-010) for a track, the `RecordingId` for a recording (ADR-039 §6).
- **Precision:** a frame offset at the stream's native rate (samples), shown as time (0:23:44.002). No float seconds.
- **Facts about a position say what it is.** For example `Performer: <dj>`, `song part: drop`, a setlist item. The kinds are open; readers tolerate unknown kinds (ADR-053).
- **Stored as facts on library subjects** (ADR-035), as per-source claims where the source matters (ADR-063). The fold is only in `library_projection`.

### 2. Only positions, no spans

- A set starts at a position and ends at the next set's start, or at an explicit "set ends" position.
- The span is derived in aggregation, by rules that depend on the facts attached. It is never stored.

### 3. Who uses it

- **Recordings:** sets and DJs, plus a setlist as metadata on the stream.
- **Tracks:** phrases, drops, intros. ADR-067's phrase model is the beat-based form of this; whether it later becomes positions with a `song part` fact is open (§7). Nothing in ADR-067 changes now.

### 4. Source: by hand first

- Marked by hand in the console, on the waveform. The waveform (ADR-036, ADR-054) comes before marking, so a position can be placed visually.
- Later sources, each a claim of its own: automatic tracklists from Pi playback events, and rekordbox history.

### 5. Exports are derived

FLAC cue sheet, MP3 CHAP, `.cue` and timestamped description text are projections of the positions. None is stored.

### 6. Decided (Joakim, 2026-12-05)

1. Precision is samples at the stream's native rate, shown as time.
2. Only positions, no spans (§2).
3. Only the node owner marks positions. Attribution follows the node's own facts.

## Open

- Whether positions are a sub-entity of their stream (the upstream request) or plain subjects with the stream in their key.
- The event model for the facts that lifecycle follows (purging a recording removes its positions).
- Whether a recording's frame offset counts across the concatenated part chain or per part.
- Whether a track's positions must survive a re-encode. `AudioHash` is a hash of the encoded bytes (ADR-010): it survives retagging, but a re-encode changes it. `PcmHash` (ADR-012) survives a lossless re-encode.
- Whether ADR-067 phrases migrate to positions.
- The kind list for `song part` and the roles of a set (see ADR-067 §5 blocks).

## Alternatives considered

- **Chapters on recordings only.** Rejected: tracks need the same thing, and it would be built twice.
- **Stored spans (start, end).** Rejected (decision 2): spans drift out of step with the positions they come from, and the fold can derive them.
- **Positions as float seconds.** Rejected: not sample accurate, and rounding differs between exports.

## Consequences

- **One marking tool** for sets in a recording and phrases in a track, once the waveform exists.
- **Marking is blocked on the waveform** (ADR-036 is accepted, not built).
- **Exports need no extra storage,** but each needs a derivation with its own tests.
