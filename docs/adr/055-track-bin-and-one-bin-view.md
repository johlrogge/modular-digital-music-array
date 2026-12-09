# ADR-055: Track bin and one Bin view

## Status

Accepted, 2026-12-08 (Joakim). Amends ADR-033 §6.2 and §7 (one bin view, `mdma bin`) and ADR-039 §11.3 (the merged page). Builds on ADR-053 (new fact kinds). Links #178 (one purge model across layers).

## Context

- Joakim (2026-12-08): a track bin matters more to him than the playlist bin, which exists (ADR-033). Recordings have a bin with purge (ADR-039 §11 and its 2026-12-03 amendment).
- A binned track is already today's `Deleted` fact (`TrackDelete`, `TrackRestore`, hidden from every view, blob kept). What is missing is a way to free the disk and a view that shows all three kinds together.

## Decision

1. **One Bin, three kinds:** tracks, playlists (ADR-033) and recordings (ADR-039 §11). The bin of each kind keeps its own protocol and storage; the user sees one list and one set of verbs (`ls`, `restore`, `purge`, `empty`).
2. **A binned track is its `Deleted` fact.** No migration. `TrackRestore` retracts it, as before.
3. **Purge a track** (`TrackPurge { hash }`):
   - Only a binned track: otherwise `NotBinned`. An unknown hash is `NotFound`.
   - The tombstone is written FIRST: the fact `Purged { timestamp }` on the track. Then the track's stored file(s) go: the files in `blobs/xx/` named by the hash, whatever the extension. A symlink there is unlinked, never followed; `blobs/` and `blobs/xx/` must be plain directories or the purge stops (`PurgeFailed`). Covers stay (the cover sweep owns them). No derived cache keyed by a track hash exists on the node yet; one that is added joins the list of files a purge removes.
   - **Why a new `MusicValue::Purged`, not `library.lifecycle = Purged`:** the owned layer refuses service facts (`ServiceFactsToOwnedLayer`) and the track fold reads typed values only. ADR-053 lets a new variant ship once every reader is at release 0.57 or later. The recordings keep the generic `library.lifecycle` fact in their own layer.
   - **Every fact stays:** plays, energy, cues, grid, ItemId. A purged track is still binned (hidden); Bandcamp still knows the purchase and does not download it again.
   - **Idempotent:** a second purge answers zero totals. A half-done purge (tombstone written, files left) is finished by a repeat, by `empty`, and by a sweep at library start.
   - The dedup archive, USB copies and the queue are untouched.
4. **Never rewrite playlists.** A purged track's line resolves to unavailable with reason "purged" (`EntryError::Purged`); an insert of a purged hash is refused (`TrackPurged`).
5. **`TrackRestore` of a purged track is refused:** "its audio was purged; upload or import the same file again to bring it back (the original of a converted track does not restore it yet)". A track that is not in the bin is `TrackNotBinned`, never an internal error (one decision, `IndexedTrackInfo::restore_plan`, for the library and its stub).
   **Re-adding the file is the restore.** `KnownFiles` says `purged`; a Content-tier match of a purged track plans `Outcome::Restore`, which upload and USB import send like a new file. The ingest of a duplicate whose hash is the track's own (the track is in the bin and purged, or its file is missing) puts the audio back in this order, so the user's file is never lost:
   1. copy it to `<blob>.tmp` in the same folder, check its hash, rename it in (a file already at the place is accepted only when it hashes right);
   2. retract `Purged` and `Deleted`; if that fails, remove the copy, and the inbox file stays;
   3. only then remove the inbox file.

   An `EncodedFrom` match (the AIFF original of a converted track) or an Audio/Pcm match is `Outcome::Purged`: skipped and said in words ("re-adding this original does not restore a converted track yet"); the user's file is never deleted by it. A sweep of the inbox that deletes known files must not treat `purged` as "have".
6. **`KnownFiles` says `purged`** (`TrackState::Purged`), by every tier. `library_scan` counts purged files apart from "deleted on the node" (`purged`, and `restored` for the ones that are sent).
7. **Locking.** A purge (one or all) takes the library's `retire_gate` with `try_lock` and answers `Busy` when it is taken. The gate is what every retiring path (merge, dedup, duplicate ingest, identity backfill) already holds across its check-then-write; `TrackRestore` and the restore-on-ingest take it too, so a purge cannot interleave with any of them. `try_lock` rather than waiting, so a long merge answers "busy, try again" and not a console timeout. Listing takes no gate.
8. **Protocol:** `TrackBinList` → `BinnedTracks [{hash, artist, title, binned_at, bytes, playlist_refs}]`; `TrackPurge {hash}` → `TrackPurged {totals}`; `TrackBinEmpty` → `TrackBinEmptied {tracks, totals}`. `totals` is `{freed, deleted, kept_shared}` (`BinTotals`, the shape of the recordings' `PurgeTotals` without the "takes" names, which are on that wire). `kept_shared` is always 0 for tracks: a blob is named by its own hash and nothing shares it (the field keeps the shape of the recordings' totals). `empty` takes the gate per track and stops with `PurgeFailed` (what was done so far) if another job takes it part-way. Dedup never picks a purged member as the winner, and a merge into a purged winner is refused (`TrackPurged`). Refusals: `TrackNotFound`, `TrackNotBinned`, `BinBusy`, `TrackPurgeFailed {hash, done, message}`, `TrackPurged` (restore).
9. **Console routes** (status table below) and **CLI** `mdma bin`.
10. **Confirm text** for `mdma bin empty`: "Empty the bin? Deletes for good: N tracks (X MB), M playlists, K recordings (Y). This cannot be undone." and, when archived duplicates exist, "N archived duplicate copies are kept". `--yes` skips the question; without it, `empty` is a usage error that states the counts and size and asks the node to delete nothing.

## Console routes and statuses (never an error as 200)

| route | does |
|---|---|
| `GET /api/bin/tracks` | list |
| `POST /api/bin/tracks/{hash}/restore` | restore |
| `DELETE /api/bin/tracks/{hash}` | purge one |
| `DELETE /api/bin/tracks` | empty the track bin |
| `DELETE /api/tracks/{hash}` | move to the bin |

| refusal | status |
|---|---|
| NotFound | 404 |
| NotBinned | 409 |
| Purged (restore) | 409 |
| Busy | 409 + `Retry-After` |
| PurgeFailed | 500 with message and what was done |
| invalid hash in path | 422, the library is not asked |
| wrong answer variant or old node | 502 |
| no gateway | 503 |

## CLI

`mdma bin ls [--kind track|playlist|recording] [--json]`, `restore <id>`, `purge <id>`, `empty --yes`. An id is a track's hash prefix, a playlist's bin id (`name.ms`) or a recording's uuid prefix, resolved across kinds; an ambiguous id is refused and the matches listed. A kind whose source is not installed says "not installed". Kept as aliases: `library track delete|restore` (delete says "restore with `mdma bin restore <hash>`"), `playlist bin ...`, `playlist rm`, `recordings ...`.

## Status of each kind

| kind | bin | restore | purge | empty | state |
|---|---|---|---|---|---|
| track | `Deleted` fact | retract `Deleted` | tombstone `Purged`, then files | all, finishes half-done | this ADR |
| playlist | `playlists/.bin/` | `PlaylistRestore` | `BinPurge` | `BinEmpty` | ADR-033, built |
| recording | `library.lifecycle` Binned | Restored | Purged, then files | `EmptyBin` | ADR-039 §11, built |

## Console UI (slice T4, done)

- **Move to bin:** "Move to bin" ends every track's menu (below a separator), acts at once (`DELETE /api/tracks/{hash}`), toasts "Moved to bin" with Undo (`POST /api/bin/tracks/{hash}/restore`), and reloads the catalogue and the playlists. No confirm. A set (`collMenuItems`, and the Album and Artist page buttons) says "Move N songs to bin": every track is tried in order, one Undo restores what was binned, and a partial failure is said in the toast. The playlist page has no set button: a playlist's lines are not the tracks' to bin (its rows have the track menu).
- **One page at `#/bin`** (`binView.js`): sections Tracks, Playlists, Recordings, each a `binSection` (`bin.js`, which replaces `binPage`), with its own rows, Restore and Purge. `#/recordings/bin` redirects to it. The Recordings section says "Not running" only when the node's sources (`GET /api/sources`) include none with the `recordings` capability; that section is then nothing to empty. A recordings list that fails to read (a 503 there means no gateway) is a failure like any other kind's: the section says so and Empty bin is blocked. A 503 on a recordings restore, purge or empty says "The recordings source is not running on this node." Every irreversible action (purge one track, Empty bin) asks through `confirmIrreversible` (its optional `text` carries the ADR wording). Empty bin and "Move N songs to bin" are disabled while they run, and the move says "Moving N songs…" first. Only recordings in state `binned` count for Empty bin (purged ones have no audio left), as in the CLI.
- **Purge** asks with the wording above (size, and "It is in N playlists; those lines will show as unavailable"). **Empty bin** is one button for all kinds: it waits until every section has been listed (a kind that failed to list blocks it, as in the CLI), asks with the per-kind counts and the track size, then calls each kind's empty route in turn and reports each kind's result; a failure in one kind does not hide the others.
- **Words for refusals** (`binLogic.js`): `reason` `purged` says "Its audio was purged; add the file again to bring it back.", `busy` (409 + Retry-After) "The library is busy; try again in a moment.", `not_binned`, 404 and a stopped purge (`purge_failed`, with what was done) each have their sentence.
- A playlist line of a purged track reads "Purged: add the file again to bring it back" (`logic.js unavailableReason`). The playlists API now sends `reason_kind` (`unknown`, `ambiguous`, `not_canonical`, `purged`, `other`) beside the `reason` sentence, and the console matches on the tag, not the sentence.
- **`TrackDelete` is idempotent** (service and stub, contract scenario `binning_a_binned_track_again_changes_nothing_and_one_restore_brings_it_back`): binning a track already in the bin writes nothing and answers success, under the `retire_gate`, so one Undo always restores. The playlists' empty answer carries no count, so the empty result says "all playlists".
- **Known limits.** (1) Empty bin races: the confirm text counts what was listed; a track binned in another tab between the listing and the click is emptied too, and the toast reports what the node answered. The empty routes take no list, so the node cannot refuse a changed bin. (2) Undo of a big set: the toast's Undo lasts about six seconds (core.js `toast`), and the move itself goes one request per track; an Undo after the window is the Bin page's Restore.
- **Not in the console yet:** the "N archived duplicate copies are kept" line (the number is not on any console route; the confirm omits it, `emptyConfirm` takes it when a route gives it) and the size of the recordings (the recordings list carries sizes as text per part, not bytes).

## Consequences

- The web UI gets one page for all three kinds (a later branch, after the unified track list). Until then the playlist bin and the recordings bin keep their pages.
- **Compatibility.** `TrackState` and `EntryError` gain variants, and the 0.57/0.58 clients cannot decode them: a `KnownFiles` or `PlaylistEntries` answer that names a purged track fails to parse there. So the CLI and TUI must be upgraded together with the node, and the gateway and library are deployed together (the `mdma-library` template depends on `mdma-gateway>=${version}`). From this release `TrackState` has `#[serde(other)] Unknown` and `EntryError` decodes an unknown refusal as `Other { hash, reason }`, so the next new reason does not repeat this.
- **Follow-up:** a file the ingest keeps in the inbox because it only stands behind a purged track is logged (warn) on every pass, and is not reported to the client or marked; a retry each pass is harmless but noisy. The planner promises a restore only when the entity is the file's own content hash, so uploads and USB import do not send such files. Reporting them (an ingest warning) belongs to the inbox/ingest-result slice.
- **`mdma bin empty`** refuses (a node with no recordings layer is "not installed", not a failure to list) (nothing deleted) when a kind cannot be listed, and asks only for what the bin lists; a purge cut short is finished by the library's start-up sweep or by purging that track again.
- **Routes.** The playlist bin keeps `/api/bin/:id` for now; moving it under `/api/bin/playlists/:id` is for the UI slice (bin.js changes with it).
- **Release note (CHANGELOG):** "Added the track bin: `mdma bin ls|restore|purge|empty` lists tracks, playlists and recordings together; a purged track keeps its facts and comes back when you upload the same file again. Upgrade the CLI/TUI with the node."
- Tracks cannot be un-purged by the library alone: only the file brings them back.
- #178 (one purge model across layers) can now compare three implementations of tombstone-then-delete.
