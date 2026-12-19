# ADR-046: Upload by diff over HTTP

## Status

Accepted, 2026-12-08 (proposed 2026-12-07). Points marked **Decided** are Joakim's (2026-12-07); the rest is the architect's proposal.

- **Builds on:** ADR-010 (AudioHash), ADR-012 (PcmHash), ADR-013 (dedup, `Replaces`), ADR-020 (client-owned sources, `mdma`/`Upload`), ADR-037 (AIFF→FLAC, `EncodedFrom`, pending ingest), ADR-030 (local reads, one fold).
- **Related:** ADR-016 (client-collected facts), ADR-035 (service-owned facts), #139 (console upload: 500 MiB batch limit, silent hang), #188/#190 (later auth work).
- **Amended by ADR-063 (2026-12-11):** S3b writes Retag claims; no User guard.

## Context

- `mdma upload FILE` (`projects/mdma-cli/src/transfer.rs`) runs `scp` with Joakim's key, as user `mdma`, with `StrictHostKeyChecking=no`, into `/music/inbox/`. It then sends `IngestFile` for each file, with writer `mdma`/`Upload` and the fact `Source("upload")`. It shows no progress and does no dedup, and a beta tester has no key.
- Uploading a 100 GB library at 2.4 GHz takes 6–14 h (estimated at 2–5 MB/s; S0 measures it), and most of it is usually on the node already. Matching is tiered:
  - unchanged file of any format: its ContentHash, or `EncodedFrom` for an AIFF stored as FLAC (`known_entity`, `components/library_service/src/service.rs`);
  - retagged MP3/FLAC/WAV/M4A, or an AIFF stored as an AIFF blob: AudioHash, which skips tags;
  - retagged AIFF that became FLAC: PcmHash only, and the client must decode to get it.
- The console's `POST /upload` (`projects/mdma-console/src/main.rs`) buffers a whole multipart body in memory (500 MiB cap, #139).

## Decision

### 1. Command

- `mdma upload <PATH>`. PATH is an audio file, a ZIP or a folder.
  - A ZIP is extracted locally to a temporary folder beside the cache (not on a tmpfs), flat: only the audio, by file name, in a folder named for the ZIP (`inbox_utils::zip_folder_name`, the rule the console's inbox uses too, S6). Entry-count and unpacked-size limits keep a ZIP bomb out.
  - A single file is a folder of one. Every input takes the same pipeline: scan → hash → KnownFiles → plan → upload new files → ingest → send retag facts.
- **Decided:** no options for the storage path, the SSH user or the SSH key, and no SSH at all; HTTP to the node. The node comes from `MDMA_NODE`/`--node` as for every command.
- `--dry-run` stops after the plan.
- Hidden files and folders (`.DS_Store`, `._x`), which `InboxPath` rejects, are skipped without a word.
- Names the inbox cannot hold are skipped and reported, checked with `InboxPath::new` itself (the node's rule):
  - non-UTF-8 names;
  - folders deeper than `InboxPath::MAX_DEPTH` (16, one constant shared by the node's inbox walk and the client); such a folder is not read.
- Inbox path: `<folder name>/<path relative to PATH>`.
- A symlinked file is the file, keyed by the path of the link; a symlinked folder is not followed.

### 2. Local hash cache (**Decided:** OS cache dir, hashes only)

- Location: `dirs::cache_dir()/mdma/upload-hashes.json`. It is written atomically (a temporary file renamed over it), readable by its owner only (0600), and is safe to delete. A file that cannot be read, or that another version wrote, is an empty cache.
- Key: (absolute path, size, mtime in ns). The path is the scan's: canonical for the root, and the path of the link for a symlinked file.
- Value: ContentHash, plus AudioHash v1 and PcmHash v1 when computed. Each hash carries its version prefix, so a new algorithm version misses the cache. A value that is no hash is a miss.
- It holds paths and hashes only, never audio or tags. What a ZIP unpacks to is not cached.
- Pruning: a scan forgets the entries under its own root that it did not find (deleted, moved, hidden). Entries outside the root stay, so an unplugged drive keeps its hashes.
- Hashing runs in parallel (four readers), each file in one read: `audio_hash::hashes` parses the layout, then one sequential pass feeds every byte to the content hasher and the audio ranges to the audio hasher.

### 3. Library request `KnownFiles`

    KnownFiles { files: Vec<FileIdentity> }            // 1..=1000, else invalid request
    FileIdentity { content: ContentHash, audio: Option<AudioHash>, pcm: Option<PcmHash> }
    -> KnownFilesResult(Vec<FileMatch>)                 // same order as the request
    enum FileMatch { New, Known { entity: ContentHash, by: MatchTier, state: TrackState, others: u32 } }
    enum MatchTier { Content, EncodedFrom, Audio, Pcm }  // tried in this order, first hit wins
    enum TrackState { Live, Deleted }

- **Batching:** the client sends 1000 identities per request. A larger batch (or an empty one) is refused, so the reply stays bounded. A probe of one identity goes before the scan, so a node that predates `KnownFiles` fails at once, not after the hashing.
- **One definition of "known":** ingest dedup and `KnownFiles` share one function for the Content and EncodedFrom tiers, `library_projection::known_content`. Hashes compare by their digest (prefix and case do not matter). The service's `known_entity` is a thin call of it under the tracks lock, and there is no second index of aliases.
- **First hit wins:** the first tier that hits answers, whatever a later tier would say.
- **Merged or replaced copies:** a hit that `Replaces` retired resolves along the lineage to the copy that is live now. `entity` is a live or a soft-deleted track. The exception is a lineage that cannot be followed (it leaves the index or loops, which `dedup unfinished` reports): the hit itself is then the answer, retired, at its own tier. A member with such a lineage is left out of an Audio or Pcm group. A fully retracted entity with no heir is `New`.
- **Audio and Pcm tiers:** these can hit several entities (an ADR-013 group). `entity` is the newest live copy; a deleted copy only when the whole group is deleted; ties go to the lowest hash (the dedup listing's order, one comparator, `newest_first`). `others` counts the rest. The same sound twice on one track is one copy.
- **Deleted:** a soft-deleted match (`deleted_at` set) is `state: Deleted`. **Decided:** the client skips it and reports it with its short hash and the hint `mdma library track restore`.
- **Where it runs:** read-only. It is implemented as a read in `library_projection`, so the node and a client replica answer alike (one fold, ADR-030).
  - Each request builds its content and alias maps (`ContentKeys`, the same keys ingest dedup asks through `known_content`) and its Audio→entity and Pcm→entity maps from `tracks`, once for all the files, and keeps nothing between requests.
  - No long-lived index is added until a measurement shows it is needed.
- **Classification:**
  - `Content`/`EncodedFrom` = unchanged, skip;
  - `Audio`/`Pcm` = retagged (§4);
  - `New` = upload (§5).

### 4. Retagged files: facts, not audio (**Decided:** no audio upload)

- **Which tags:** exactly ADR-037's tag facts: Title, Artist, Album, TrackNumber, DiscNumber, Year, Bpm, Key, Genre, Comment and the catalog field.
  - The client reads them with the same `tag_facts` code as ingest. `tag_facts` is moved to a small client-safe component, as `audio_format` was, never reimplemented.
  - Not sent: file facts, name facts, encoder fields (file-derived, ADR-013), pictures, ItemId and Source.
- **New or different** (**Decided**): protect manual changes, and treat values the node has never seen as correct in the uploaded file.
  - For each tag attribute, a local value is sent only if the node has NEVER held it for that track: it appears in no fact for that attribute in the entity's history, current or superseded.
  - A value the node held before and moved away from is not sent, because the node's change wins.
  - A live value written by the user identity (`mdma`/`User`, a manual edit on the node) is never overwritten. It is reported as "kept node edit".
  - The upload never retracts. A tag missing locally leaves the node's value alone.
- **Release fields** (**Decided**): Album, AlbumArtist, TrackNumber and DiscNumber are sent on an Audio or Pcm match like the other tags. The plan and the dry run list them before anything is written.
- **Provenance:** each fact is a `WriteFact` on the live entity with source `upload_source()` (`mdma`/`Upload`, ADR-020).
  - The library folds facts by latest-wins and handles their lifecycle (merge, delete, retract) without interpreting them (ADR-035).
  - `mdma fact retract --origin Upload` undoes them.
- **Ambiguity:** two or more local files that resolve to the same entity get no facts, and they are reported. This covers the same audio on an album and on a compilation (ADR-010).
- **Retagged AIFF:** until S5 a retagged AIFF has no PcmHash, so it is `New`. It uploads and becomes a duplicate that the ADR-013 scan offers to merge (ADR-037 §9).

### 5. Console route `PUT /api/inbox/files/<rel>`

- **Path:** `<rel>` must parse as `InboxPath` (400 otherwise). Its first bytes must sniff as ingestible audio through `audio_format::sniff` (415 otherwise). *Amended by S6: the route also takes a `.zip` and unpacks it; the CLI still extracts locally.*
- **Headers:**
  - `Content-Length` is required (411 without it);
  - `X-Content-Sha256` (lowercase hex; 400 if malformed) is *optional since S6* and held to when sent (422 on a mismatch).
- **Limits:**
  - a file larger than `UPLOAD_MAX_BYTES` (4 GiB) is refused with 413;
  - a `Content-Length` that would leave less than 1 GiB free on `/music` is refused with 507.
- **Streaming:** the body streams to `<dir>/.<name>.part` and is hashed as it arrives, never buffered. The leading dot hides the file from the inbox scan and from `InboxPath`.
  - A second PUT to the same `<rel>` while one is in flight gets 409.
- **Finish:** the received length must equal `Content-Length` and, when it was sent, the SHA-256 must equal the header (S6: it may be absent). Then the server fsyncs the file and places it under the final name (S3: a hard link, not a `rename`), and answers `201 {path}` with the final `InboxPath`.
  - A final name that holds the same bytes answers 200 with that path (an idempotent retry).
  - A different file under that name gets the next `unique_path` name, and the 201 names it.
  - Nothing is ever overwritten.
- **SHA mismatch** (header sent): the `.part` is deleted and the server answers `422 {error, expected, actual}`. The client restarts that file from byte 0, up to 2 retries, then reports it as failed. A mismatched file is never renamed and never ingested.
- **Resume (S4):**
  - `HEAD` answers 200 with `Content-Length` and `X-Content-Sha256` for a finished file, 200 with `X-Part-Length: n` for a partial, and 404 for nothing.
  - The client resumes with `PUT` and `Content-Range: bytes n-(N-1)/N`.
  - A sidecar `.<name>.part.sha256` stores the expected hash and total. A resume with a different hash or total, or with `n` ≠ the length of the `.part`, gets `416` with `Content-Range: bytes */have`. The server re-hashes the existing prefix before it appends.
  - Before S4, a dropped connection deletes the `.part`. From S4 it is kept.
  - The console's startup sweep removes `.part` files and sidecars older than 24 h.
- **Auth:** none, the same as the console and the guest SMB share on the LAN.
  - The new write surface: anyone on the LAN can write audio up to the cap into `/music/inbox`, never outside it (`InboxPath`), never over an existing file, and never past the free-space reserve.
  - Auth is #188/#190's concern, and this route must be listed there.

### 6. Ingest per file (**Decided:** ingest as soon as possible)

- After each 201, the CLI sends `IngestFile { path, writer: upload_source(), facts: [Source("upload")] }`. Ingest overlaps the next upload.
- **Outcomes:**
  - `Success` reports the hash.
  - `Pending` (an AIFF queued for conversion, ADR-037) counts as uploaded and is reported as "converting", without waiting.
  - `Failure` leaves the file in the inbox, where the console shows it, and is reported.
- The CLI states its own source (ADR-020), so the console route stays a pure file sink. The browser (S6) ingests through the existing `POST /api/inbox/ingest`.

### 7. Progress

All progress output goes to stderr.

1. **Scan:** the number of files and bytes.
2. **Hash:** files and bytes done out of the total, and cache hits.
3. **Plan summary:** new (count and size), unchanged, retagged (with the facts to send), deleted on the node, the same file twice in one scan (counted once) and skipped. `--dry-run` lists each line with `--list`. The summary is the command's output (stdout), the progress is stderr. The "ambiguous" category (two files resolving to one entity) belongs to S3b with the retag facts; S2 says only that a retagged file's tags will be compared and sent in a later version.
4. **Upload:** a bar on a TTY with bytes done and total, a moving-average MB/s and an ETA, plus one result line per file. Without a TTY, one line per file.
5. **Final summary:** the exit status is non-zero if any file failed. Ctrl-C keeps the `.part` files for resume.

### 8. Removing scp

The following are removed:
- `SshKeyArg`, `DEFAULT_SSH_KEY`, `ssh_key_option` and `expand_tilde_with`;
- `--ssh-user`, `--inbox-dir` and the variables `MDMA_SSH_KEY`, `MDMA_SSH_USER` and `MDMA_INBOX_DIR`;
- `scp_file`, `upload_host`, their tests and the help-row test.

The console's `POST /upload` stayed for the browser until S6, which moved it onto the PUT route and retired `POST /upload` (closing #139's 500 MiB limit and #240).

## Why

- **Most bytes are already on the node.** Identity tiers the library already keeps turn hours into minutes, and one ask per 1000 files keeps the protocol cheap.
- **Retags as facts.** Sending retags as facts keeps one blob per sound. The library keeps no upload-specific logic, and the facts stay undoable by their source.
- **HTTP to the console.** The console is already the node's file surface. HTTP needs no keys or accounts, gives the client the byte counts for progress, and lets the server verify the content hash before anything enters the inbox.
- **One pipeline** for a file, a ZIP and a folder means no special cases.

## Alternatives considered

- **SMB (guest share).** It does no dedup, gives no per-file ingest trigger, and progress depends on the OS. It stays available for manual copying.
- **scp or rsync.** They need SSH keys, accounts and host-key handling. rsync diffs by path and mtime, not by audio identity, and has no node at the other end that knows about retags.
- **AIFF→FLAC on the client.** It needs a local ffmpeg or flac. **Decided:** a future option.
- **WebDAV.** It is a larger surface (PROPFIND, MOVE, locks) for one verb. The browser can use the same PUT route (S6).
- **Uploading retagged files anyway** and leaving them to the dedup scan. Rejected by Joakim: it costs bandwidth and leaves duplicates to merge.

## Consequences

- **Protocol:** the library gains `KnownFiles`. Gateway, library and console redeploy together (ADR-004). A new CLI against an old node gets the upgrade message (ADR-016 §5).
- **Ingest identity:** uploads keep the `mdma`/`Upload` source and `Source("upload")`.
- **Retag facts** can change what an existing track shows. The plan and the dry-run list every attribute before anything is written.
- **Disk:** the console now writes large files into `/music/inbox`, guarded by the size cap, the free-space reserve and the 24 h sweep of stale `.part` files.
- **The client** grows `audio_hash` (S2) and, with `--pcm`, the PcmHash decoders (S5).

## Phases

- **S0:** measure SMB vs scp vs curl PUT on stage2 at 2.4 GHz. Record the MB/s here.
- **S1:** `KnownFiles` in `library_projection` and the service, covering the tiers, the lineage redirect, Deleted and the 1000-file limit. Golden wire test.
- **S2:** `mdma upload <PATH> --dry-run`: scan, parallel hashing, the cache and the plan summary.
- **S3:** the PUT route (streaming, `.part`, SHA check, rename, limits, `InboxPath`), the CLI upload with progress and retries, ingest per file, and removal of scp. **Done** (2026-12-08). Decided while implementing:
  - **Route** (`projects/mdma-console/src/api/inbox_files.rs`): its refusals use the console's error contract (`{error, kind, detail}`, ADR-049 §7.2) with the §5 statuses, not a bare `{error, expected, actual}`: a SHA mismatch is 422 with `detail: {expected, actual}`. Kinds: `invalid` (400, 411, 415, 422), `too_large` (413), `no_space` (507), `busy` (409), `failed` (500). A body of another length than `Content-Length` is 400; a body that breaks off is 400.
  - **Early and late checks:** the path (400) and the file name's audio extension (415) and the headers are checked before a byte is read; the content sniff (`inbox_utils::detect_file_type`, audio only, no ZIP) is done on the finished `.part` after the hash matches, because an ID3 tag can be megabytes long (415 and the `.part` is removed).
  - **No overwrite:** "rename" is a hard link of the `.part` to the final name, then the `.part` is unlinked; the link fails where the name exists, so two racing uploads never overwrite one another. A name that holds the same length and SHA-256 answers 200; any other gets `unique_path`'s next name (`a_1.flac`) and 201 names it. The same-path guard is an in-memory set in `AppState` (409); a dropped connection drops the handler, whose guard removes the `.part`.
  - **Free space** is that of the `--music-root` volume (`statvfs`); the pure rule is `check_limits`, tested apart because a test cannot fake a full disk.
  - **CLI:** a transfer is tried again up to 2 times (waits of 2 s and 4 s) after a network failure, 408, 409, 422, 429 or a 5xx other than 507; it restarts from byte 0. A 400, 411, 413, 415 or 507 is not retried. The HTTP client has no overall timeout (the node answers a big file only after it has read and checked it). Ingest is sequential after each upload (not overlapped with the next transfer; the library call is short and an AIFF returns "converting" at once).
  - **Output:** stdout is the plan summary of `--dry-run`, then three lines (uploaded / ingested, converting, not ingested / failed to upload); stderr has the live line on a terminal and one result line per file, `retry n/2` lines, and the hashing progress. Exit status 1 if any file failed to upload or was not ingested. Retagged files are not sent in S3 (the summary line says tags come in a later version, S3b). A ZIP is unpacked flat by the client as in the dry run and each file goes over the same PUT.
  - **Removed:** `--ssh-key`, `--ssh-user`, `--inbox-dir`, `MDMA_SSH_KEY` for upload, `MDMA_SSH_USER`, `MDMA_INBOX_DIR`, `scp_file`, `upload_host`. They go without a deprecation period (§8 says removed); an old command line gets a usage error. `MDMA_SSH_KEY` stays in `devenv.nix` for the SSH scripts.
  - **Auth:** none (§5); the route must be listed with #188/#190.
  - **Stalls (B1):** nothing waits for ever. On the node every wait for a body chunk is bounded by `UPLOAD_IDLE` (60 s): on a timeout the answer is 408, the claim is freed and the `.part` removed. In the CLI every PUT has a timeout of its file's size at 50 kB/s plus 2 minutes (the node answers only after it has read and checked the file). 408 is retried like a network failure.
  - **Early refusals (B2):** a request refused before its body is read (path, headers, 413, 507, 409) has its body read and thrown away (network only, up to the declared length, up to 16 MiB for a 413) before the answer, so a client still sending several MiB reads the status and not a broken connection. A test with the real route on a real port and the real reqwest client pins it (without the drain it fails with a disconnect).
  - **Out of space:** a 507 stops the run: the remaining files are listed as not sent (`NOT SENT`), and the exit status is 1.
  - **Changed files:** a file whose size or modification time is not as it was scanned is not sent (`changed since it was scanned`); 422 stays retryable.
  - **Names:** the same bytes are found along the whole series (`a.flac`, `a_1.flac`, ...) so a retry always lands where it did; a link that cannot be removed after the hard link is not an error; the directory is synced after it.
  - **Links (symlink rule):** the node walks the folders of the path one by one below the canonical inbox; a link that leads out of it is 400 and nothing is made behind it (a link to a folder inside it is followed). The `.part` is removed first (a link planted there goes, not its target) and created exclusively. A name whose `.part` would be over 255 bytes is 400.
  - **Exit status:** it is 1 if any file failed to upload, was not ingested, was not sent, or could not be read (an unreadable file counts as failed).
  - **Types:** `Outcome::New` carries the file's hashes (no side map that could drop a file); the CLI sends a `CanonicalHash`, and the node parses the header into one. The route, the header name and the size cap are constants of `inbox_utils`, used by both sides.
- **S3b:** retag facts (§4): extract `tag_facts`, send values the node has never held, with the User guard and the ambiguity rule, `WriteFact` with the upload source.
- **S4:** resume (`HEAD`, `Content-Range`, sidecar, sweep) and `--jobs N`. With `--jobs` the free-space check must reserve the bytes of the uploads in flight (S3 checks each file alone against the volume, so concurrent uploads can overcommit it).
- **S5:** `--pcm`: local PcmHash, so retagged AIFFs stored as FLAC match.
- **S6:** the console's Add music page uploads on the PUT route. `POST /upload` is retired. **Done** (2026-12-19, #240: a file over 500 MiB was refused with a misleading "Error parsing `multipart/form-data` request", answered with a 200). Decided while implementing:
  - **The hash header is optional, and held to when sent.** A browser would have to read a file twice to send it (once to hash, once to send), which is slow for a big file on a phone; SubtleCrypto does not stream, so it needs the whole file in memory too (incremental hashing in JS is possible, and could be added later without a change to the route). The node hashes the body as it arrives either way and records its own hash, so a missing header costs only the end-to-end check, not the inbox's integrity. The CLI still sends it.
  - **The route takes ZIPs from the browser.** A `.zip` streams like a file (length, optional hash, `.part`), then each audio entry is streamed on from it by `inbox_utils::for_each_audio_entry`, and placed by the rule of a file (S3): its own `.part`, hashed as written, sniffed (not audio is passed by, so are dot-files such as `__MACOSX/._x.flac`), placed by hard link: never overwritten, never written through a link, the same bytes again are the same file (200 if nothing is new, else 201). **Placement rule (one, shared):** `<folders of the ZIP>/<ZIP name without .zip>/<file name>`, flat; `inbox_utils::zip_folder_name` is what the CLI's report and the node's inbox both use. The answer is `{path: <that folder>, files: [<inbox path>...]}`.
  - **Limits for a ZIP:** at most what `/music` has free beyond the 1 GiB reserve is unpacked, asked again before the unpacking (507, `no_space`), and at most the entry and byte limits of `ZipLimits` (413, `too_large`); bytes are counted as they are read. A ZIP that is none or has a bad entry is 415, one with no audio is 415, a corrupt entry too. Whatever fails removes every file and folder this request made; the typed `inbox_utils::ZipError` gives each its own words. Bandcamp's ZIP unpacking uses the same entry iterator (through `extract_zip`) but still names files with `unique_path`; it does not place by hash.
  - **`POST /upload` is retired** (multipart, buffered whole, 500 MiB, errors answered with a 200). The page sends one `PUT` per file, one after the other, so a refusal is that file's row with the node's own words and a non-2xx status. `GET /api/inbox` says `max_bytes`, and the page refuses a larger file before it sends a byte (a browser sees a refusal sent while it is still sending as a reset connection); the node's 413 stays.
  - **Not done: the folder picker.** The page has no "upload a folder" control. `webkitRelativePath` is mapped to the inbox path (`uploadName`), so the plumbing is there when the control is added.
  - **Not here:** a big file's ingest can outlast the 5 s and 10 s waits on the library request (the CLI's "NOT ingested: Timed out", though the node finishes): #241.

## Open questions

1. **Hashing in the browser.** *Answered by S6:* it is not needed for correctness. The header is optional, so the browser sends none; an incremental SHA-256 in JS stays possible as a later end-to-end check for those who want it.
2. **Batched writes.** Should retag facts move to a batched, validated `PushFacts` (ADR-016 §2.3) once its whitelist grows past marks?
