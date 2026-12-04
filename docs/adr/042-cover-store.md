# ADR-042: Cover store — one content-addressed directory of cover images, shared by library, console and mdma-usb

## Status

Accepted, 2026-12-04 (Joakim decided D1–D9 as recommended). Issue #173. Slices S0 (this ADR), S1 (the component and the recordings move), S2a (the fold and the protocol), S2b (the writers and the backfill, §5) and S3 (the sweep, §7) are implemented; S2c is planned.

- **Amends:** ADR-039 §5.2 (recordings covers moved from `/music/recordings/covers/` to the shared store) and ADR-013 amendment 2026-11-17 (the inherited cover becomes a hash; §5 below).
- **Builds on:** ADR-010 (content hashes), ADR-035 (service-owned facts), ADR-039 (recordings, `recordings.cover`), ADR-013 (cover follows the `Replaces` chain).

## Context

- **Library covers are named by the track, not by the image.** `cover-art/<track hash>.<ext>` holds one copy per track, so an album with twelve tracks holds twelve identical images. JPEG, PNG, GIF and WebP are all accepted.
- **There is no general prune.** Only dedup archives a cover (`dedup.rs`); nothing removes a cover whose tracks are gone.
- **Recordings covers are already content-addressed**, in `/music/recordings/covers/<sha256>.<ext>`, written by the console and read by mdma-usb (`SetMetadata` check, render). They are a second, separate store with its own `CoverKind` (JPEG and PNG only).
- **All services run as `mdma`**, so a file one of them writes is readable by the others. Old CLI replicas skip fact lines they do not know.
- **Joakim's aim (#173):** one store, covers kept by the hash of their bytes, no duplicates, and a way to remove what nothing uses any more, without ever losing a cover something still shows.

## Decision

1. **A shared `cover_store` component (D1).**
   - It is a Polylith component used in-process by whoever holds the image bytes: the console on an upload, the library at ingest and heal, mdma-usb to look a cover up.
   - There is no cover service. No image crosses NNG (a 20 MB message over IPC was rejected).
   - **Writes happen in-process; only the library removes files.** No other service deletes from the store (§7).
2. **One directory, `/music/covers/<sha256 hex>.<ext>` (D2, D3).**
   - The name is the SHA-256 of the file's bytes (the same `content_hash_reader` that hashes blobs) and an extension for the kind. The extension is for people and file tools; the hash is the identity.
   - A lookup by hash tries the four extensions (`CoverStore::find`). Only regular files count; a symlink is never followed.
   - It is created by the package (`mdma-library` run script, `mdma-usb` INSTALL, both owner `mdma`) and by the store itself when missing.
3. **Four kinds.**
   - `CoverKind` moves from `recordings_facts` into `cover_store` and is extended to `Jpeg`, `Png`, `Gif` and `Webp`, detected by magic bytes, never by name.
   - **Uploads stay limited to JPEG or PNG of at most 20 MB**, by one rule, `cover_store::check_upload(len, head)`, used by both the console route and the CLI. The store itself takes all four, because covers extracted from audio files can be any of them.
   - `CoverHash(CanonicalHash)` in `music_primitives` names an image, serialised as `"sha256:…"` (64 lowercase hex digits); a short form is refused when it is parsed or decoded. `RecordingCover` wraps it, and the wire form of `recordings.cover` is unchanged.
4. **Writing is atomic and idempotent.** `put(bytes)` detects the kind (an unknown kind is refused, leaving no file and no directory), hashes, writes to a temporary file in the store directory, syncs it, sets mode 0644, renames it and **then syncs the store directory**, so a power loss after the console answers 201 cannot leave a `recordings.cover` fact that names a cover that is gone (a recording's cover cannot be repaired, §7). If the file already exists with the length of the bytes it is not rewritten: its modification time is touched and `created` is false. The touch is what the sweep's grace period counts from (§7). A file of the right name but another length, or a symlink, is written again over (the rename replaces it); a file that cannot be touched is an error, not a silent "held".
5. **A new fact key `CoverArt` with a backfill (D4, D5) — S2a, S2b.**
   - A new `MusicValue::CoverArt(CoverHash)` states a track's cover by the image's hash. `CoverArtPath` is never rewritten and stays readable, so old nodes and replicas are unaffected.
   - **Every writer states hashes (S2b).** Ingest and the cover heal put the image in the store and assert `CoverArt` together with `CoverArtPath` in the same write; a heal that finds another image than the track's own hash asserts the new one and then retracts the old, so a stale own hash never outranks a fresh path. The kind of an image is told by its first bytes (`CoverKind::detect`), not by the MIME type of the tag; a picture that is none of the four kinds gets no `CoverArt` and no `CoverArtPath` and is counted, never an abort. `CoverArtPath` and the `cover-art/` files are still written, for old replicas, until S2c.
   - **The startup backfill (S2b)** runs before the library answers, after the cover heal's extraction (see "Order at start"), and is idempotent. It folds the lineage first, then looks at every live track that is not retired and whose **own** `cover` is none (the track's own field, not the effective cover):
     - own `CoverArtPath` and the file exists: the bytes are put and `CoverArt` asserted (*migrated*);
     - own `CoverArtPath` and the file is gone: the art is re-extracted from the blob, the file is repaired, the bytes put and `CoverArt` asserted (*re-extracted*); a blob with no picture asserts nothing (*no art*);
     - no own cover but one inherited along `Replaces` (an heir): see below (*heirs*);
     - an image of no cover kind: nothing is asserted (*unknown kind*);
     - a cover fact that names a path outside `cover-art/` is never read (*failed*), as is anything that cannot be read, stored or written; it is tried again at the next start.
     A track that has no cover fact at all is left to the cover heal, which extracts from its blob. The facts carry the library's own derived source (`mdma-library`, origin `Unknown`), as `CoverArtPath` always did. Retired tracks are never written to.
   - **Order at start.** The cover heal's extraction (tracks that name no cover: path and hash stated together) runs first, then the backfill, so an heir with art of its own is stated once, by its own image, and never by its inherited hash first and then replaced. A cover file is "gone" only when it is missing or empty; any other read error (a directory, a permission error) counts `failed` and nothing is overwritten. An inherited path outside `cover-art/` counts `failed` with a warning, as an own one does. The heir's hash is checked against the store (`CoverStore::find`); when the store does not hold that image the bytes of the inherited path are used, else `no_art`. A track with no blob and a gone cover file is `no_art`.
   - **The report** is one log line at the start: `migrated, heirs, re_extracted, unknown_kind, no_art, already_done, failed, deferred, unmigrated`. The second start finds every cover stated and writes nothing (`already_done`; only the tracks that still have no art are counted `no_art` or `unknown_kind` again). The cover heal's own summary (and `ReindexCovers`) gains an `unknown kind` count.
   - **What must reach zero for S2c's "zero unmigrated" gate** is `failed` + `deferred` (logged as `unmigrated`): these are tried again at the next start (`deferred` is the heirs skipped because the lineage was not read to the end). `no_art` and `unknown_kind` are final states, not retried into a `CoverArt`; S2c must list them and decide (an `unknown_kind` track whose legacy file still shows an image would lose it when the legacy path is retired).
   - **Heirs (D5).** A merge heir gets the inherited cover hash asserted as its own cover, so a cover no longer depends on walking the `Replaces` chain (ADR-013 amendment). The hash is the one the joint lineage fold gives with the inherited path (both from one lineage member); when the inherited cover has only a path, the hash is that of the file's bytes, put in the store. The heir shows the same image as before. It keeps showing the inherited legacy path as well (the path of the same image), so readers of `TrackInfo.cover_art_path` see no change. `AlbumCovers` and `TrackInfo.cover` work on hashes.
   - **Dedup stops archiving covers (S2b).** In a shared store retiring one track says nothing about whether its image is unused. A merge archives the loser's blob only; the `cover-art/` files stay until S2c, and the sweep (S3) archives what nothing refers to.
   - **Start cost.** The backfill reads the whole fact stream once more at start (the lineage fold), so the lineage (play times and inherited covers) is current from the start instead of from the first read that needs it.
6. **References count in every lifecycle state (D6).** A cover is in use when it is the cover of any live track (its own, inherited, or the album cover shown for it), or the latest `recordings.cover` of any recording in any lifecycle state: active, binned or purged. A binned recording keeps its cover, so a restore never finds it gone.
7. **Archive, never delete; a 24 h grace; manual first (D7) — S3.**
   - **The request and the command.** `LibraryRequest::CoverSweep { apply }` (CLI: `mdma library covers sweep [--apply]`) moves unreferenced covers to `archive/covers/`, under the archive root the duplicate merges use (`mdma library archive` lists them, `archive empty` is still the only deletion). It never deletes a file. `--apply` is explicit; the default is a dry run that reports what would move. An older library answers the unknown variant with a refusal, as it does any request it does not know.
   - **Only the library removes files.** The sweep lives in the library service; the console and mdma-usb only `put`. The legacy `cover-art/` directory is not swept (S2c retires it).
   - **The reference set is the EFFECTIVE covers, computed once in `library_projection`** (`referenced_covers`, over the same `effective_covers` and `AlbumCovers` the display uses; the service counts nothing itself):
     - every live, unretired track's effective cover: its own, else the one it inherits along `Replaces`, which includes the hash of a retired loser that a live heir inherits. A deleted (hidden) track counts: it can be restored;
     - the album covers, which tracks without a cover of their own show, even when the track that represents the album is itself retired;
     - the latest `recordings.cover` of every recording in ANY lifecycle state (`RecordingsProjection::referenced_covers`, which includes a recording that states nothing but a cover). A replaced or retracted cover is not a reference.
     It is not every live `CoverArt` assertion: an assertion that is not what any track shows (an inherited one that the track's own cover outranks, say) is not a reference, and counting every assertion would keep images nothing displays. A track with only a legacy `CoverArtPath` names no stored image (the paths are under `cover-art/`), so the path form protects nothing in the store; an image `put` for such a track and not yet stated is protected by the grace period.
   - **Fail closed.** If the references cannot be computed in full, nothing is archived, nothing is counted and the report says why. The report is either `Refused { reason }` or `Swept(counts)`, so a refusal cannot carry counts. The reasons are all decided in one pure function over the gathered values (`assemble_references`): the track index could not be brought up to date, the lineage was not read to the end (an heir's inherited cover may be missing from it), the recordings layer could not be read, or a `recordings.cover` line could not be decoded (it may name an image in use; the refusal names the recordings). A line that is not even valid JSON cannot be told to be a cover line, and is not counted as one. A store directory that cannot be listed, or (for `--apply`) an `archive/` or `archive/covers/` that is not a plain directory, refuses too, before anything is counted.
   - **An absent recordings layer is not a failure** (D1). A node whose recordings log does not exist (the package is not installed) has no recordings, so none refers to a cover; the report says so (`recordings_layer_absent`) and the CLI prints it. Every other error reading the layer still refuses.
   - **The retire gate is held for the whole sweep**, from before the catch-up to after the last move. A merge holds the gate from its checks until its loser is retired, so none can retire a loser between the moment the lineage is refreshed and the moment the tracks are read (that would drop the cover the heir inherits from the references and archive it). Merges, the archive's emptying and the sweep are serialised; the lock order (`retire_gate` before `cursor` before `tracks`; the recordings fold takes no other lock) allows it.
   - **The sweep over `/music/covers/`.** Only regular files named `<64 hex>.<ext>` are looked at: symlinks, directories, dotfiles (a write's temporary file) and any other name are ignored. A file nothing refers to and whose modification time is 24 hours or more before `now` (injected in tests) is moved. A younger one is `in_grace` and kept: a `put` of an image the store already holds touches it, so an upload that no fact names yet survives, as does one whose modification time is unknown or in the future.
   - **The move.** It runs under the retire gate (above), one file at a time, through the same `move_into_archive` as the merges' archive moves: the directories from `archive/` down must be plain (a symlink in their place refuses), and an archived name is never overwritten (a numbered name is used). After each move the file is looked at again: if its modification time differs from the one seen before the move or is now inside the grace period (a concurrent `put` touched it), it is moved back and counted `returned` (when the store holds the image again already, the archived copy stays in the archive, so a copy may remain there). A `put` that finds the file gone writes the image anew and the archived copy stays archived. `put` itself looks at the file again after its touch, and writes it anew when it is gone, not a regular file or the wrong length, so a sweep that moved the file between the put's first look and its touch cannot leave the put believing the image is held.
   - **A clock that runs ahead.** The grace period counts against the node's clock. On a Pi whose clock runs ahead (before it reaches NTP, say) a fresh upload may look old; the re-stat after the move is then the only protection (it compares the modification time with the one seen before the move). That matters before any automatic sweep exists: the manual one runs with a person who can see the clock. A file that stays archived is stamped with the time it was archived, which is what the archive's listing and `archive empty --up-to` read; stamping after the re-stat (under the gate) is what lets both checks see the file's real age.
   - **The report** (`CoverSweepReport { applied, outcome }`): `Refused { reason }`, or `Swept` with `referenced`, `in_grace`, `archived` and `archived_bytes`, `would_archive` and `would_archive_bytes` (dry run), `returned`, `failed` (one message per file that could not be moved or moved back), `missing_recording_covers` and `recordings_layer_absent`. A recording's cover that the store does not hold cannot be repaired (no blob holds it); it is listed. The CLI exits 1 for a refusal or a failure.
   - There is no automatic sweep until the manual one has run on prod.
8. **Explicit keys (D8).** The fact key says what it holds: `CoverArt` carries a hash, `CoverArtPath` a path. No key is reinterpreted by its value's shape.
9. **The old routes stay (D9).** The console keeps `GET /cover/:track_hash` and `PUT /api/recordings/covers` (same JSON, same 201/200/415/413). A new `GET /covers/:hash` (S2a) takes the image's 64 hex digits (400 for a short or malformed one, 404 for an unknown one), serves the file with the media type of its `CoverKind` and `Cache-Control: public, max-age=31536000, immutable`, and opens it with `CoverStore::open` (no symlink followed, regular files only).
    - **The view-model carries one `cover_url`** (S2a). The console builds it on the server for each track: `/covers/<hex>` when the library states a cover hash, else the legacy `/cover/<url-encoded track hash>` when it only knows `CoverArtPath`, else null. It replaces the old `has_cover` flag, so the browser has no rule of its own for choosing between the routes.
    - **One member's covers along the lineage.** A track inherits the path and the hash of the one lineage member replaced last (chosen by when it was replaced, then by its key, never by a cover's value), and the album shows the covers of one representative track (the smallest content hash with any cover). Within a tier the hash is what is shown and the path the fallback; the tiers are the track's own, then inherited, then the album's.
10. **Moving recordings covers (S1).**
    - At start the library calls `adopt_dir("<music>/recordings/covers")` once, before answering, and logs the report.
    - A file moves when its bytes hash to its name (same filesystem, rename). If the store holds the same bytes the source is removed; if the store's file of that name is corrupt, the verified file replaces it. A file that does not hash to its name stays where it is and is reported. Symlinks, subdirectories and hidden files (a crashed write's debris) are ignored. The legacy directory is removed once it is empty. It is idempotent.
    - **One-time window at the first boot after the upgrade.** mdma-usb and the console may start before the library has adopted `recordings/covers`, so for those moments a recording's existing cover is found in neither place (`SetMetadata` refuses it, a render reports `CoverNotFound`). It is not lost: it is found as soon as the library's start has run the adoption, and asking again works.
    - The console `PUT`, the `SetMetadata` existence check and the render's cover lookup use `CoverStore` (`put`, `find`). The purge leaves covers alone. mdma-usb gets `--covers-dir` (default `/music/covers`).

## Slice plan

| Slice | What |
|-------|------|
| S0 | This ADR. |
| S1 | The `cover_store` component, `CoverHash`, `CoverKind` moved, callers switched, the library adopts `recordings/covers`, packaging. |
| S2a | The fold and the protocol: `MusicValue::CoverArt`, heirs, `AlbumCovers` and `TrackInfo.cover` on hashes. |
| S2b | The writers state hashes, the startup backfill, dedup stops archiving covers. Risky: rehearse on stage2 and back up prod's fact log first. |
| S2c | Retire the legacy paths once prod reports zero unmigrated tracks. |
| S3 | `mdma library covers sweep [--apply]` (§7). |

#174 can start after S1 and S2a.

## Alternatives considered

- **A cover service over NNG.** Rejected (D1): it moves up to 20 MB per message over IPC for no gain; every caller already has the bytes in hand.
- **Keep `recordings/covers/` and the library's `cover-art/` apart.** Rejected (D2): two stores, two hash conventions, and duplicates across them.
- **Name files by hash only, with no extension.** Rejected (D3): `<hex>.<ext>` serves with the right type from a plain file server and opens in tools.
- **Reuse the `CoverArtPath` key with a hash as its value.** Rejected (D4, D8): old replicas would read a hash as a path. A new key is skipped by them.
- **Delete unreferenced covers.** Rejected (D7): archive with a grace period; an emptied archive is the user's decision.
- **Count only active recordings as references.** Rejected (D6): a binned recording can be restored and would find its cover gone.

## Consequences

- One image is one file, however many tracks and recordings show it.
- A cover upload from the console is readable by mdma-usb and the library without a shared group (all run as `mdma`).
- The store has several writers and one remover. The grace period and the fail-closed rule are what keep a sweep from racing an upload.
- Until S2b, library tracks still use `cover-art/` and `CoverArtPath`; only recordings covers live in the shared store.
- `recordings_facts` no longer defines cover paths or `CoverKind`; `TakeLayout` has no `covers`, `cover` or `cover_paths`.

## See also

- ADR-039 (USB sources and recordings): `recordings.cover` and the covers directory this store replaces.
- ADR-013 (duplicate merge rules): the amendment 2026-11-17, cover inheritance along `Replaces`, which heirs (§5) make a plain hash.
- ADR-035 (service-owned facts on library subjects).
