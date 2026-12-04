# ADR-042: Cover store — one content-addressed directory of cover images, shared by library, console and mdma-usb

## Status

Accepted, 2026-12-04 (Joakim decided D1–D9 as recommended). Issue #173. Slices S0 (this ADR) and S1 (the component and the recordings move) are implemented; S2a, S2b, S2c and S3 are planned (§10).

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
   - A startup backfill puts each existing cover file in the store (or re-extracts it from the blob when the file is gone) and asserts `CoverArt`.
   - **Heirs (D5).** A merge heir gets the inherited cover hash asserted as its own cover, so a cover no longer depends on walking the `Replaces` chain (ADR-013 amendment). `AlbumCovers` and `TrackInfo.cover` work on hashes. Dedup stops archiving covers.
6. **References count in every lifecycle state (D6).** A cover is in use when it is the cover of any live track (its own, inherited, or the album cover shown for it), or the latest `recordings.cover` of any recording in any lifecycle state: active, binned or purged. A binned recording keeps its cover, so a restore never finds it gone.
7. **Archive, never delete; a 24 h grace; manual first (D7) — S3.**
   - A sweep (`mdma library covers sweep [--apply]`) moves unreferenced covers to an archive. It never deletes a file. `--apply` is explicit; the default reports.
   - A cover younger than 24 hours (by the modification time `put` touches) is never archived, so an upload that has not yet been stated as a fact survives.
   - **The sweep fails closed:** if the reference set cannot be computed in full, nothing is archived.
   - A recording's cover that is missing cannot be repaired (no blob holds it); it is reported.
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
| S2b | The backfill. Risky: rehearse on stage2 and back up prod's fact log first. |
| S2c | Retire the legacy paths once prod reports zero unmigrated tracks. |
| S3 | `mdma library covers sweep [--apply]`. |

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
