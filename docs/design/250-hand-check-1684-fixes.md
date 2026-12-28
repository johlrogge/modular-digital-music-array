# #250/#262: fixes from Joakim's hand check (Ludwig 1684)

Planned by the architect, 2026-12-28. Nothing is built yet.

## F1. Deck: Shift+Right, PgDn while paused, PgUp while playing

The cause is `markTarget` (`logic.js:1127`).
- **Forward** takes the first mark strictly after the position. A seek lands 0-1 ms short of the mark, because the engine floors to samples. So when paused, forward targets the same mark again and the deck never moves.
- **Back** goes to the previous mark only within 150 ms of landing on one. While playing, the second press comes later than that, so it lands on the start of the same phrase again.

Fix: the deck steps from a step cursor, as the editor does.
- `aim` holds the mark the last step went to.
- A position within about 20 ms of a mark counts as being on it.
- From a mark, a step goes to the next mark. From between marks, forward goes to the next mark and back to the start of the previous bar or phrase, never a restart of the current one (Joakim, Ludwig 1688). The editor's `motionTarget` keeps "nearest that way" because its cursor sits on beats it chose; the deck's playhead is wherever playback is.
- `aim` is cleared by a beat step, a pin, a track change, or the playhead leaving the span.

## F2. Editor: `dB` says "No hot cue B of yours"

This is working as designed (ADR-059 §3): another source's cue is not the user's to delete. Copying the cues alone doesn't fix it:
- deleting the copy lets rekordbox's B show again;
- copied memory cues would show twice.

Fix, C4 "make the cues yours": cues work like grids, the whole set from one source.
- A new fact, `CueSetByUser`. While it is live, only the user's cues show.
- `Adopt` copies every cue that shows, in one batch and one undo step, each keeping its off-beat offset.
- "Revert to rekordbox cues" retracts the marker and the copies.

This needs Rust work (`music_facts`, `library_projection`, the IPC and the console routes) and amends ADR-059. 3-4 days.

## F3. A-H against a-h

What is written down, in ADR-067 §9:
- `ma`-`mh` set a hot cue;
- `'a`-`'h` jump to it (capitals accepted);
- `dA`-`dH` delete it, capitals only, because `dd` and `dm` are taken.

Nothing records "capitals only". Fix: capitals after `m`, `'` and `d`, and the help says A-H. `ml` (like) is in the ADR but not wired.

## F4. Different keys in the deck and the editor

| Meaning | Deck | Editor |
|---|---|---|
| Beat step | ←/→, n beats | j/k |
| Step size | `,` `.` | none (counts) |
| Bar | Shift+←/→ | J/K |
| Phrase | PgUp/PgDn | h/l |
| Hot cue jump | 1-8 | `'a`-`'h` |
| Hot cue name | 1-8 | A-H |

Proposal: one module, `transportKeys.js`, read by both.
- The editor learns ←/→, Shift+←/→, PgUp/PgDn and `,` `.`.
- The deck learns `'A`-`'H`.
- Hot cues are lettered A-H everywhere.

Kept apart, because they can't be shared:
- hjkl in the editor (the page's rows own j and k);
- 1-8 as pads on the deck (the editor's digits are counts).

## F5. Deck focus lost when the preview changes from outside

The cause: `show()` unmounts the deck's root and mounts a new one for a new track, so the focused button is detached.

Fix:
- One root per deck, with the track as state.
- The controls are drawn while the new track loads.
- Step buttons use `aria-disabled`, so they keep the focus.
- A late answer for the old track is dropped.

## Slices

| Slice | What | Size | When |
|---|---|---|---|
| S1 | F5, deck focus | 1 d | first |
| S2 | F1, deck step cursor | ½-1 d | after S1, same worktree |
| S3 | F3, capitals | ½ d | parallel with S1/S2 |
| S4 | F4, shared keymap | 1-1½ d | after S1-S3 |
| S5a | C4 in Rust | 2-3 d | any time |
| S5b | adopt in the editor | 1 d | after S3 |

S1-S4 are JS only.

## Gloria (devops, read-only)

- **The stick:** the stick in stage2 is MDMA_TEST, not JOHLYROGER. Its one track gave no bar-phase result.
- **Library data:** MDMA's Gloria grid comes from the rekordbox stick (130 BPM, first beat at 1846 ms). Every cue sits on a beat of it within 1 ms, and all but hot cue 3 are on bar starts (hot cue 3 is half a bar in).
- **Two copies:** the library has two copies of Gloria: 36ccc2a883ef (24-bit, no cues) and c86812e15ac8 (16-bit, with cues).
- **Audio:** the kicks sit about 10 ms after the grid's beats, which is probably the measuring method.
- **Not explained:** no cue-to-grid offset in the data explains what Joakim saw. The rekordbox side still needs the JOHLYROGER stick, read-only.
