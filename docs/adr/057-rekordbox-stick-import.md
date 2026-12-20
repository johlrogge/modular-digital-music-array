# ADR-057: Rekordbox stick import

## Status

Accepted, 2026-12-10 (Joakim).

- **Amends:**
  - ADR-045 item 2: `pioneer_export` is no longer the only user of cdj-media (see its amendment of 2026-12-10).
  - ADR-034 §4: a new energy source and the stick energy rule (see its amendment of 2026-12-10).
- **Builds on:**
  - ADR-005: the rekordbox round-trip contract (MDMA is the primary; no Pioneer facts in the library).
  - ADR-018: a source's identity is its tool plus origin kind.
  - ADR-034: rating ↔ energy, `Stars::from_rating`, the three-way merge.
  - ADR-045: cdj-media and the stick layout (`PIONEER/rekordbox/export.pdb`, ANLZ, `Contents/`).
  - ADR-046 and ADR-048: `KnownFiles`, `library_scan`, the upload plan, the OS hash cache.
  - ADR-047: the track matcher evidence ladder.
  - ADR-052: file tags win for title and artist.
  - ADR-056: tests prefer memory over disk.
- **Issues:** #200 (import rekordbox analysis from a Pioneer USB stick), #205 (finer BPM precision; grids from ANLZ).
- **Amended by ADR-069 (beat grids at rekordbox precision), 2026-12-20:** the Precision section (decision 8): the stick states whole ms and hundredths per beat, and MDMA stores the fitted grid in ns and nBPM; a grid is constant when one lattice has every listed beat on its ms. Planned for the comparison: beat lists at stick precision (ADR-069 §5).
- **Amended 2026-12-10 (Joakim): the node is the primary target; one rekordbox source; the grid records its method.** "I want the stick import to work from plugging into mdma, via mdma_usb."

  - **Release 2 (node, Drives page) is the main way in; release 1 (laptop CLI) stays, and uploads audio too.** Both run one per-track pipeline over the same component. Release 1 is merged (S0, fe4da806).
  - **The policy is the component `rekordbox_import`, extracted from mdma-cli (3c2d6268), never copied.** It holds `apply_import`, `Enricher`, the grid decision, `Precision`, `ImportInput`, the planning of `rekordbox_report`, the energy merge (`EnergySync` over an in-memory `Bases`), the metadata ladder over a `TrackLookup`, the stick stages `states_of` and `resolve`, and the read-only stick reader. The CLI keeps argument parsing, XML file reading, its own hashing (OS cache), `rekordbox-exchange.json`, the upload transport and printing; the node keeps the mount, the drive walk and the inbox copy.
  - **The import reports data, not text.** `rekordbox_import_report` (serde only) holds the plan summary, pages, the selection and the job status; one wording, `rekordbox_import::words`, is printed by the CLI and sent as the status `lines` by the node. The old value's source (decision 7) is shown once the library exposes it (#203); until then old → new only.

  - **Decision 3 is reversed: one rekordbox source for both inputs.** XML and stick facts are written as `rekordbox_source(version)`. `REKORDBOX_USB_ORIGIN` and `rekordbox_usb_source` are removed, `energy_sources()` is back to two (user, rekordbox), and the CLI's origin list loses "imported from a rekordbox USB stick". Two sources for one rekordbox did not sit right, and one source lets a later import retract a grid the other input wrote.
  - **The beat grid records how it was obtained.** `MusicValue::BeatGrid` and `BeatGridInfo` gain `method: Option<GridMethod>`, with `GridMethod::{RekordboxStick, RekordboxXml}` (snake_case on the wire), written only when present. A grid without it (every grid written before this) reads as method unknown. The projection carries the method of the latest grid; a retract names the stored value, method included; comparing two grids (decision 8) ignores the method. The precision is not stored: it follows from the method (`ImportInput { method, precision }`, with the precision taken from the method), because precision is a property of the incoming data, not of the source. BPM, key, cues and energy carry no method.

  - **Rekordbox is master for BPM and key data, nothing else (amends decisions 6, 7, 8).**
    - *BPM data is BPM, key and beat grid*: the grid is the BPM's placement in time. For these, a real difference (beyond the incoming precision, decision 8) is taken from the import being run and listed old → new. XML and stick follow the same rule. On the stick path they cannot be deselected; for XML, `--enrich` still decides whether facts are applied at all.
    - *Everything else is not master and is optional*, all three on by default:
      - **playlists**: written per playlist, replacing a same-named MDMA playlist (marked "replaces" in the review);
      - **cues**: added when not present at the incoming precision (decision 9's label rule); a local cue is never removed or moved;
      - **energy**: ADR-034's merge against a 0★ base (decision 6), written as `rekordbox_source`: fill empty, agreement writes nothing, a conflict keeps MDMA's and is reported.
    - Decision 7's "the stick wins over MDMA's own analysis" and decision 8's "the import being run wins real differences" apply to BPM, key and grid only.
  - **Late grid conflict.** When ingest shows two stick tracks to be one library track (an auto-merge) with grids that differ, the first applied grid stays, the second is reported and nothing is written for it. *The rule (S9b):* a library track is decided from all its settled copies by the one path `apply_entity`, which `import_collection` and the per-track job share; when a conversion finishes, the track is decided again over the copies already applied and the new ones, and copies that disagree on a grid (or on a metadata field) are a conflict: the local value is kept and the conflict is reported. A later run that meets both copies as the library's decides them together and reports the same conflict, writing nothing. A write that fails because the library is unreachable is transient for the whole library track: the job applies the track again (idempotent) with the usual backoff; a refusal stays a counted, reported failure and is not retried. *Future:* resolving it needs manual intervention (a review of the two grids), which is not built.

  - **Selection.** An import takes a selection: every playlist with some first ("fast lane"), or only chosen playlists and, optionally, orphaned tracks (tracks in no playlist), all or some; and which optional kinds to apply. A playlist's tracks come with their audio and their facts. The plan is paged (playlists, a playlist's tracks, orphaned tracks, changes per section (BPM, key, grid, cues, energy, metadata: every metadata field is one section, and each change names its field), buckets, unlisted audio), never cut off at a fixed number of rows.

  - **One per-track pipeline, gradual, with no timeout.** Tracks are processed in selection order. A track whose file the library has is applied at once. A track whose audio must come in is sent (node: copied from the import mount into the inbox and `IngestFile`; CLI: the `mdma upload` transport), followed through the library's conversion status (`GetStatus` conversions by inbox path, and `KnownFiles`), and applied the moment it is in the library. The status shows counts per stage, bytes, playlists written and recent items; the console and the CLI poll it, and the user may leave and come back. Cancel stops between files and between tracks; files already handed to the library finish converting and are applied by the next run.
  - **Failures are broken or transient.**
    - *Transient: retried automatically, never dropped:* a copy or upload interrupted (I/O error during the read or the transfer, a dropped connection, the node or library unreachable, HTTP 5xx or a timeout); a library conversion in `Retrying` (the library retries it; the job waits); a copy that does not hash to the plan's hash (a bad read on a read-only mount: read again, up to three times). Retries back off from 2 s to at most 60 s with no limit on attempts, shown as "retrying (attempt n: cause)". The user may cancel. A node out of space is transient too ("retrying (attempt n: the node is out of space)"), unlike `mdma upload`, which stops at the first file that does not fit: the stick import waits for room. A drive that is taken out ends the job as cancelled (the existing eject/unplug path), not as failed tracks.
    - *Broken: permanent for this file:* the file the pdb names is not on the stick; it is empty or unreadable (`EACCES`, macOS decmpfs); a name the library cannot hold; the library refuses it at ingest as undecodable or unsupported; a conversion `Failed` (the library retried to its limit); still a hash mismatch after three reads. Ingest refusals carry a typed kind; a refusal of unknown kind counts as broken.
    - *A playlist with a broken track is still written*, with a comment line in the broken track's place: `# missing: <Artist - Title> (<reason>; rekordbox stick <label>)`. The playlist format already treats `#` lines as non-entries, and edits keep them byte for byte. A later run that brings the track in replaces the playlist, and the comment disappears. A playlist is written once each of its selected tracks is applied or broken; transient tracks hold it back until they settle.
  - **Resume is re-plan; no job state is kept.** If the job, mdma-usb or the CLI ends, the next plan finds what is done: applied facts compare as unchanged, copied files reuse their inbox path, and files still converting are seen in the library's conversion status and not sent again. The node hash cache (ADR-048 §8) keeps a re-plan to reading the database and a stat walk. Nothing starts on plug-in or after a restart (ADR-048 §2).

  - **Node pipeline (mdma-usb, `Plan { kind: Rekordbox }`):** mount for import (read-only, `nosymfollow`); read `export.pdb` and ANLZ into memory; hash the audio the pdb lists through `library_scan` with the node hash cache; `KnownFiles` over local IPC; resolve (decision 4); dry run → the plan. Start with a selection runs the pipeline; the drive is unmounted after the last file is sent, so it can be ejected while conversions and facts finish. Audio the pdb does not list is counted, not imported; the music import of ADR-048 is offered for it.
  - **CLI pipeline:** as release 1, plus audio. New-and-unmatched files are uploaded unless `--no-audio`, through the same pipeline, with the same per-track progress (amends decision 10's "before resolution": a track is applied when its own audio is in, not after all uploads). Flags: `--only-playlist NAME` and `--first-playlist NAME` (repeatable), `--orphaned all|none`, `--skip playlists,cues,energy`, `--no-audio`, `--dry-run`. Ctrl-C cancels; running again resumes.
  - **Detection on plug-in is a hint, read-only** (3238c835). Identify marks a medium holding `PIONEER/rekordbox/export.pdb` (not followed through a link) as `MediumContent::RekordboxStick`; the plan decides for sure (HFS+ sticks are only mounted by the plan). A rekordbox stick cannot be registered (`NotRegistrable`): no marker is ever written to it.
  - **Decision 11 holds unchanged.** On the node every mount of the stick is read-only; real runs happen only on `mdma-stage2.local`; `CDJ_RB_HW1` is never written.

  - **"Future: selectable grids" is restated per method.** The library can hold one latest grid per method: rekordbox stick, rekordbox XML, later the node's analysis and user edits (new `GridMethod` variants), and grids written before methods existed (unknown). The user later selects the active grid per track (or a node default). Until then the latest grid is active (`library_projection` folds Latest), and an import retracts the grid it supersedes whatever its method. When selection arrives, an import retracts only a grid of its own method. Grids are never mixed: a grid is always whole, from one method.

  - **Removed or replaced:** "Out of scope: the Pi path" is removed. In Consequences, "`energy_sources()` grows to three sources" and "the library can tell stick facts (`RekordboxUsb`) from XML facts" are replaced by "stick and XML grids are told apart by their method; every other rekordbox fact is one source". In the test plan, "Provenance: stick facts carry `rekordbox_usb_source`" becomes "both inputs write `rekordbox_source`; stick grids carry `method: rekordbox_stick`, XML grids `rekordbox_xml`; a grid without a method reads as unknown".
- **Amended 2026-12-11 (Joakim): unresolved playlist entries, and audio in M1.**
  - **Every playlist entry that does not resolve to a library track is written as a `# missing: <Artist - Title> (<reason>; rekordbox stick <label>)` line at its position**, for the stick and for XML alike (XML label: `rekordbox xml <file name>`). Reasons, one list for both inputs: "not in library" (the library has no such track), "ambiguous" (several library tracks match), "deleted on the node" and "purged on the node" (a stick track the node deleted or purged, named Artist - Title), and, for an entry the input has no track for at all (`rekordbox track <id>`), "file not on stick" for a stick and "not in collection" for XML. The input stage states which input it is (`Origin`), so the apply stage has no branch on it. Playlist selections name playlists by id, never by name (rekordbox names are not unique across folders); a host that takes names resolves them and refuses a shared name with its candidates listed. Nothing is silently dropped, and a playlist whose entries are all unresolved is still written. A later run that brings the track in replaces the playlist, and the comment disappears. This is no longer limited to broken audio in the node pipeline.
  - **In M1 the audio kind only appears in the plan** (count, bytes, and the default rule: on only when the stick has tracks the library lacks). Nothing copies audio; copying is the first slice of M5.
- **Amended 2026-12-11 (b): where the plan types live.** The paged plan and its summary are transport types and live in `usb_protocol` (`PlanRekordbox`, `StartRekordbox`, `PlanPage`, `Page`, `PlanRows`, `RekordboxPlanSummary`), next to the requests that carry them; rekordbox ops are requests of their own, so an older node refuses them. The selection, playlist ids, kinds of fact, reasons and changes stay in `rekordbox_import_report`, shared with the import and its wording. A plan is an immutable snapshot per plan id (a newer plan makes it `Stale`, an unplug or eject makes it `NoPlan`), and its rows state what is true of the stick and the library, never what a selection would do.
- **Amended 2026-12-14 (Joakim): the missing-line cap, broken reasons, and ambiguous lines that fix themselves.**
  - **A playlist keeps at most 20 `# missing:` lines in place; the rest are one closing `# and <n> more missing (see the import report)` line.** One rule for every playlist an import writes (stick and XML, chosen playlists and `--playlist`), decided where the lines are formatted (`track_formatter::format_playlist_lines`). The report and its counts still list every entry. A later run where everything resolves writes no comments. The closing line is a comment like the others: readers skip it and it is not an entry.
  - **Broken reasons.** `MissingReason` gains `Empty` ("empty"), `Unreadable` ("unreadable"), `Refused(kind)` ("refused: <kind>"), `ConversionFailed` ("conversion failed") and `HashMismatch` ("hash mismatch"); "file not on stick" is the existing `Absent`. One wording function (`rekordbox_import::words::missing_reason`). A reason this version does not know, written by a newer one (a plain string or a kind that carries data), reads as `Unknown` ("unknown"), so an older reader still reads the report; this version never writes `Unknown`. The new kinds are defined and worded, but no code produces them yet: the later job slices (copy, ingest and conversion) detect them.
  - **An ambiguous entry names its candidates and fixes itself.** Its line is `# missing: <Artist - Title> (ambiguous; rekordbox stick <label>) {<short1>|<short2>}`: the candidates by their short ids in a closing token that only the formatter writes (it must end the line, each id exactly 12 lowercase hex digits), so a title or reason can never pass for candidates. When dedup merges the candidates into one live track (Replaces), the library's lazy playlist repair (the one that follows Replaces chains for entry lines) replaces that comment, in place, with the surviving track's entry line (short id, never a full hash). While the candidates are still different tracks, or one resolves nowhere, the comment stays. The repair lives in `library_service` (`repair_playlist_content`) over `playlist_edit::resolve_ambiguous_comments`; the line format and its reader are in `track_formatter` next to each other. One Replaces walk (`resolve_through_replaces`) serves entry lines and these comments; a short id matches `Replaces(old)` by prefix, and a prefix that more than one successor replaces is followed to none. The token repair now writes the successor's short id too, not its full hash. The closing count line of a capped playlist is not recounted by the repair, and ambiguous entries past the cap are not written as comments, so they do not self-heal.
- **Amended 2026-12-14: MDMA records its own exports (S6).** An export through `GET /export/:hash?format=aiff|wav` transcodes (soxr resampling above the CDJ rate, dither on a depth reduction, AAC padding trimmed), so a resampled or dithered AIFF/WAV export does not carry the track's own PcmHash and rekordbox's copy of it could not be matched.
  - **After a successful transcode the console hashes the produced file (`pcm_hash`) and appends a plain attribute `ExportedPcm(PcmHash)` to the track** (tool `mdma-console`, origin `Export`): "the node exported this track as a file whose samples hash to this". It is a set (a track holds one per distinct export), not a claim family (ADR-063 §1.4 allows plain attributes), so it has no dot. It is not written when the library already knows the produced file as this track (`KnownFiles` over the file's hashes, any tier: its own samples or an earlier recorded export), which keeps it idempotent. A failure to hash or write it is logged and never fails the download.
  - **`KnownFiles` gains a last tier, `Exported`, after `Pcm`:** a file whose PcmHash is an `ExportedPcm` of a live track is "same audio (MDMA export)". A `Pcm` hit wins over it. On the wire `KnownTier::Exported`; an older client reads it as `Unknown` and skips the file. `library_scan` plans it as it plans the other same-audio tiers (never uploaded); the matcher words it "same file (MDMA export)".
  - **A merge carries it (`CarryRule::Union`, as `EncodedFrom`); dedup never groups on it.**
- **Amended 2026-12-14: the identity ladder and buckets (S9a).** Pure logic in `rekordbox_import::ladder`; the host reads, hashes and asks.
  - **One classifier.** `classify(L0Facts, Option<&Outcome>)` maps `library_scan`'s upload-plan outcome to a `Bucket`, and `stick::resolve` consumes the same buckets (`FileState` is gone). The restore rule (only a purged track's own bytes bring it back) lives only in `library_scan::plan`. A twin (`SameAsEarlier`) has the bucket of the file it repeats, and two tracks that are one file (one content hash) are copied once.
  - **Buckets (`BucketKind`, in `rekordbox_import_report`; `usb_protocol` re-exports it):** `same_file` (content or converted), `same_audio` (audio, pcm, MDMA export, or a tier of a newer node), `same_track` (new by every hash, definitive metadata match: applied, not copied; was `different_file`), `new` (was `not_in_library`), `restore` (purged, own bytes on the stick: copied), `skipped` (deleted or purged, stays so), `ambiguous` (several metadata candidates: not copied, `# missing … (ambiguous)`), `broken` and `unknown`. Old names still read; a bucket a newer version writes reads as `unknown`, also when it carries data. A `PlanPage` for an `unknown` bucket is to be refused with a typed refusal (the node has no `PlanPage` handler yet: S10).
  - **A weak metadata match on a stick is new:** its audio comes along (Joakim accepted). **`KnownByNewer` is a known track**: resolved, never copied, never reported as unknown.
  - **L0 is free** (stat of the file, the hash cache, the metadata ladder, pdb size within 1 KiB of a library blob). A FLAC's PcmHash is decoded only when L0 found a candidate (`wants_flac_pcm`). The plan's estimate (likely in library, to bring in with bytes) comes from L0 and the cache alone, counting tracks that name one file once.
  - **`copy_set`** needs `judged` in collection order (orphans are visited in the order given); a track the library has is never in it.
  - **Playlists:** a copied track resolves after the ingest and the playlist is written then; the plan words it as missing "not in library" (or "purged" for a restore) until then.
- **Amended 2026-12-14 (S10): the node's copy keeps the inbox reserve.** The node's deliver applies ADR-046's free-space reserve (`inbox_utils::FREE_RESERVE_BYTES`, the rule the console's upload keeps) before each copy: a copy that would leave less is not started and is "out of space" (the job waits for room).
- **Amended 2026-12-15 (Joakim): single tracks left out (E1).** A stick holds tracks the person does not want (yt-dl downloads, rekordbox's bundled sample files).
  - **`Selection` gains `exclude: Vec<u32>`** (rekordbox ids; written only when not empty, so a selection without it is what it was). **One rule: an excluded track is not visited at all** (`selection::visit_order` drops it), orphan or in a playlist: nothing is identified, no audio copied, no fact written. `orphaned: all|none` stays the choice for the group; single tracks are left out only by `exclude` (no `Orphaned::Only` in the console).
  - **Only visited tracks are decided, in the job and in `import_collection` alike.** `import_collection` decides grids, counts and problems over the tracks the selection visits, so an excluded copy (or a copy only in a playlist that is not chosen) no longer takes part in a library track's grid decision, and a dry run does not list an excluded track as unmatched. Playlists still classify every entry (`Entries::new(results, left_out, exclude)`, excluded first).
  - **In a chosen playlist an excluded entry keeps its place as `# missing: <Artist - Title> (excluded; rekordbox stick <label>)`**, through the new `MissingReason::Excluded` ("excluded", worded by `words::missing_reason`), under the same 20-line cap. An older reader reads it as `Unknown`. Excluded tracks are settled from the start: they never hold a playlist back. The job counts them apart from its total (`Counts::excluded`), and its summary says "n excluded".
  - **Nothing is remembered:** a re-plan shows every track again, ticked; the console's draft keeps exclusions across pages of one review only.
  - **The node says it takes exclusions in the plan** (`RekordboxPlanSummary.takes_exclude`, written only when true). An older node would drop `exclude` unread and import the tracks, so the console offers the Import ticks only when the plan says so, and otherwise says "Update the node to leave tracks out." One mechanism: no echo in the status, no check after Start.
  - The CLI does not take exclusions yet (E3); it words the reason if it sees one.
- **Amended 2026-12-15 (Joakim): three tiers, cheapest first (stick import speed).** Measured on prod: a stick of 874 tracks, 296 selected (75 estimated new), spent ~75 min in the job's identify phase before the first copy. Identify read and hashed every selected file from the stick (4.5–8 MB/s), then the new files were read a second time to copy them; a re-run right after read everything again, and nothing was logged.
  - **Why the re-run read everything is not established.** The first run completed normally, and the job did consult the node's hash cache. The cache is now saved as the run reads (at most every 10 s, `host::CACHE_SAVE_EVERY`), at the first send and at the end. Each save syncs the file before it takes the cache's name, and syncs the folder after. The progress log says how many files came from it. A drive without a file-system UUID keeps no cache at all.
  - **A cache file that cannot be loaded says why, once, and is not lost** (`library_scan::CacheProblem`, said by the host's warn port, the node's log and the CLI's stderr):
    - damaged, or of an older version: kept aside as `<file>.damaged` (an older one replaced), and a new cache is saved;
    - of a newer version: never saved over;
    - unreadable: not saved over in this run.
    A save that is refused for the cause already said is not said again.
  - **Tier 1, the hash cache: nothing read.** A stick file whose (drive, path, size, mtime) the cache knows is judged from the cached hashes (`KnownFiles`, the conversion status, the one classifier). The job counts it as `from_cache`. A cached content hash that a copy does not read as is forgotten, so the next run reads that file again.
  - **Tier 2, probably the same: nothing read, nothing copied.** The metadata ladder names exactly one library track, by more than artist and title, and the stick file weighs what that track would. The track is then `Bucket::Probable`: applied like `SameTrack` and counted as `probable`.
    - The size rules are **ADR-066 (Probable matches on stick import)**: the tolerances per format (1 MiB + 1 % for AIFF, WAV and FLAC; min(64 KiB, 0.5 %) for MP3 and M4A with their tags taken off), the same-format rule for lossy files, and the accepted risk of a wrong skip, with "Check these too" / `--verify` as the way out.
    - The library side is a projection change only: `AudioProperties` gains `bit_depth` and `channels` (the `BitDepth` and `Channels` facts the ingest already asserts). They are folded in `library_projection` with the other audio properties and left off the wire when unknown. The check reads them with `GetTrack`: no new request, no new fold.
  - **Tier 3, everything else: copy first, hash on the node.** Identify reads nothing; it answers `Identified::Unread`. The job then reads those files one by one with the fetch port, with the send's retry rules (a read that is not its own hash is read again, three times in all, then `HashMismatch`).
    - The node copies the file once from the read-only mount into `<inbox>/.rekordbox-staging/<label>/<pdb path>`, keeping the free-space reserve before every copy, discarded ones too. The content hash is taken while it copies; the audio and PCM hashes come from the copy on the node's NVMe. The library is asked, and the file is judged by the one classifier.
    - **Only copies that will be sent are made.** The job tells the fetch whether a copy could be sent (`job::Keep`, from the audio kind: every read track is visited). With `Keep::Hashes` the node hashes the file on the stick and makes no copy. A copy the library lacks (`New`, `Restore`) is kept, and put in place under its shared inbox path at the send. That is a hard link; across file systems (`EXDEV`) the bytes go to a hidden `.<name>.part` beside it, are flushed, and that is linked into place. Any other copy is deleted at once and never ingested.
    - A copy that cannot be put in place is let go, and the retry copies from the mount. Copies not sent by the end of a run (a cancel, a broken track) are deleted then. Each job first clears all of `.rekordbox-staging` (the job slot is exclusive), which removes what a run that died left.
    - **No room to stage:** the file is hashed where it is, on the stick, and no copy is kept. Identifying never waits for room; the copy at the send does, as every copy does.
    - A file the cache knows the library lacks has no staged copy: it is copied from the stick at the send and checked against its cached content hash.
  - **The staging folder is hidden, and must stay so.** The library's inbox walk skips every name that starts with a dot (`get_inbox_queue_internal`), so a staged copy is never ingested. That rule must not change while stick imports stage there. The inbox is shared over SMB: a client that shows hidden files sees `.rekordbox-staging` while a job runs. Nothing there is ingested, and the next job clears it.
  - **Trade-off:** every file that is read is written to the node's NVMe, also when it turns out to be in the library and its copy is deleted. That costs NVMe writes, cheap next to a second read of a slow stick, and gives one path for every file that is read.
  - **The CLI keeps its transport:** its fetch is `host::hash_in_place`. The stick is on the laptop, so a local read is cheap and the upload is the expensive step: it hashes first and uploads (a second local read) only what the library lacks. It never stages, so its deliver is handed no copy and its discard has nothing to delete. The shared host is one path; only the transport differs.
  - **"Check these too".** `Selection` gains `verify_probable` (written only when set). With it, the probable tracks go through tier 3 as well. The plan says the node takes it (`RekordboxPlanSummary.takes_verify`, written only when true). The console's review offers the "Check these too" tick (default off) only then, so an older node is never sent a choice it would drop. The CLI takes it as `mdma rekordbox import --verify`.
  - **Progress.** The job's `Counts` gain `from_cache`, `probable`, `to_read`/`read`, `bytes_to_read`/`bytes_read`, `kept` and `discarded`. Every track is identified before the first read, so the number to read is known up front.
    - The status line leads with the reading: "Checking 13 of 75 · 6.1 MB/s · 3 kept, 8 already in the library". It then gives the stages and "75 probably in the library, not read, 10 known from the hash cache". The speed is the node's measure, `ImportProgress.bytes_per_sec`; `cache_hits` carries `from_cache`.
    - mdma-usb logs the line at each change of phase (identifying, reading, sending, settling) and at most every 10 s.
- **Amended by ADR-063 (2026-12-11):** GridMethod User and Analysis become claimants; selectable grids are per claimant; rekordbox-wins is within the Rekordbox claimant and by tier.

## Context

- **Today the import is CLI-only and XML-only:** `mdma rekordbox import <xml>` (`projects/mdma-cli/src/rekordbox.rs`). Many DJs keep no exported XML, but they do have a stick that rekordbox wrote.
- **The import was just split in two:**
  - an input stage: parse, then `match_tracks`;
  - a source-agnostic `apply_import(playlists, results, options, library, enrich: Option<EnergySync>, out, err)`. The energy exchange state is injected.
- **cdj-media 0.2.0 (pinned, ADR-045 §7) reads as well as writes.**
  - `Pdb::from_bytes` and `Database::from_pdb` give tracks, playlists and folders.
  - `AnlzFile::from_bytes` gives the beat grid (PQTZ) and the hot and memory cues (PCOB).
  - PCO2 (cue names and colours) is raw bytes only.
- **What each format holds, and what the library can hold:**

  | | Stick (ANLZ) | XML | Current model types (`rekordbox_xml`) | Library fact |
  |---|---|---|---|---|
  | Beat grid | **every beat:** beat in bar, tempo as u16 hundredths of a BPM, time in whole ms | one `<TEMPO>` per anchor: `Inizio` (s), `Bpm`, `Metro`, `Battito`, with the decimals rekordbox writes | `TempoAnchor { inizio_seconds: f64, bpm: Option<f32>, … }` | `BeatGrid { first_beat_ms: u32, bpm: Bpm (u32 hundredths), beats_per_bar }`, **one constant-tempo anchor only** |
  | Cues | `time` and `loop_time`: u32 ms | `Start` and `End`: seconds with the decimals rekordbox writes | `PositionMark { start_seconds: f64, end_seconds: Option<f64>, … }` | `MemoryCue { position_ms: u32, kind (Loop { length_ms: u32 }), … }` |
  | Track BPM | track row: hundredths of a BPM | `AverageBpm` | `average_bpm: Option<f32>` | `Bpm` (u32 hundredths) |

- **The stick is the finer source.** It holds every beat at its exact ms with its own tempo. The XML only gives the anchors, at the decimals rekordbox prints. The exact XML decimals are measured on the `CDJ_RB_HW1` XML and stick pair, which is the same collection.
- **The facts carry no import provenance beyond their source.** Today every rekordbox import writes with `rekordbox_source(version)` = `FactSource::new("mdma", version, "Rekordbox")` (`library_ipc_protocol`), and `library_projection` folds Latest.

## Decision

1. **Release 1 is the laptop CLI.**
   - `mdma rekordbox import <stick-root> [--enrich] [--dry-run] [--no-audio]`.
   - **A directory that contains `PIONEER/rekordbox/export.pdb` is a stick.**
   - **A directory without it is refused** with a clear error: `not a rekordbox stick: <dir>/PIONEER/rekordbox/export.pdb not found (an XML import takes the .xml file)`.
   - XML input stays a file, as today.
   - **Release 2 is the Pi Drives-page path.** It needs the apply policy (`apply_import` and what it calls) moved out of mdma-cli into a component. That is an extraction, never a copy.
2. **A new component, `pioneer_import`, is a pure reader that loses nothing.**
   - Input: the bytes of `export.pdb`, plus a lookup from an ANLZ path (as the pdb names it) to that file's bytes. Output: `RekordboxTrack` and `RekordboxPlaylist`, the source-neutral rekordbox model, documented as such on the types in `rekordbox_xml`. The XML parser and the stick reader both produce them.
   - **The component never touches the filesystem.**
   - **No lossy step through the XML model.** The model types are reused only because none of them rounds below what the stick holds:
     - a beat time in ms goes into `inizio_seconds: f64` without loss;
     - hundredths of a BPM go into `bpm: f32` without loss (f32 holds every hundredth from 20.00 to 999.99, and `Bpm::from_f32` gives the same hundredths back);
     - a cue time in ms goes into `start_seconds`/`end_seconds: f64` without loss.
   - **Grid:** PQTZ becomes a `TempoSet`.
     - There is an anchor at the first beat, one at each change of tempo or meter, and one at any beat that the anchors before it would rebuild more than 1 ms off.
     - **So every PQTZ beat is rebuilt from the TempoSet within 1 ms, the stick's own resolution. This is checked by a test (decision 12).**
     - Each anchor's Battito comes from PQTZ's beat-in-bar. The existing `classify` and `grid_from_tempo` are reused.
   - **Cues:** PCOB becomes `PositionMark`: hot slots 0..7, memory −1, loops type 4 with an end, empty name.
   - **Rating:** pdb stars 0–5 become `rating = stars × 51`, so `Stars::from_rating` (ADR-034 §1.2) stays the one conversion.
   - **Playlists** are flattened as the XML parser does it.
   - **A missing or undecodable ANLZ file** keeps the track without a grid or cues and gives a warning.
   - **Guard:** if a later rekordbox_xml change made any of these fields coarser than the stick, the stick path must get its own grid type before that change lands. The rebuild test in decision 12 catches it.
3. **Provenance: stick facts have their own source.**
   - `library_ipc_protocol` gains `REKORDBOX_USB_ORIGIN = "RekordboxUsb"` and `rekordbox_usb_source(version)` = `FactSource::new(USER_TOOL, version, REKORDBOX_USB_ORIGIN)`, next to `rekordbox_source`. Because identity is tool plus origin kind (ADR-018), the library can tell XML facts from stick facts. The version is never identity.
   - The input stage chooses the source (XML: `rekordbox_source`; stick: `rekordbox_usb_source`), and `apply_import` gets it injected, the same way it gets the energy state. `apply_import` keeps no source of its own.
   - `energy_sources()` gains the new source, so a clear retracts stick energy too (ADR-034 §4.3).
   - The CLI's list of origin names (`mdma-cli/src/fact.rs`) gains "imported from a rekordbox USB stick".
4. **Identity: hash first, then metadata.**
   - Stick files are hashed through `library_scan` with the OS hash cache (ADR-048 §8), never on the stick.
   - They are resolved through `KnownFiles` first:
     - **Live:** definitive, **"same file (<tier>)"**. This is a new `MatchConfidence` variant; it skips the metadata ladder.
     - **Deleted or Purged:** skipped and reported.
     - **New:** the `track_matcher` ladder (ADR-047), with the same rules as the XML.
5. **Same track, different file.** A file that is New by hash but has a definitive metadata match (for example a hi-res FLAC in the library and an AIFF on the stick) takes the uniform path:
   - it gets playlists, grid, cues, BPM, key and energy;
   - it is reported as **"matched by metadata (different file)"**;
   - its audio is not uploaded.
6. **Energy from stick ratings.** There is no stored base for a stick; under ADR-034 the base counts as 0★.
   - An empty local energy is filled.
   - Agreement writes nothing.
   - Disagreement is a conflict: local wins, and it is reported on every run.
   - Energy is written with `rekordbox_usb_source`.
   - `rekordbox-exchange.json` is neither read nor written for a stick import.
7. **Stale stick grids: the stick wins over MDMA's own analysis.** Rekordbox is the master for grids.
   - Every change is listed as old → new, with the source of the old value.
   - A dry run comes first.
   - The plan shows the stick's export date.
   - There is no staleness logic.
8. **Precedence between XML and stick facts.**
   - **One rule: compare at the precision of the incoming source.**
     - Each input declares its precision: the stick in whole ms and hundredths of a BPM; the XML at the decimals rekordbox writes for `Inizio`, `Bpm` and `Start`, measured on the `CDJ_RB_HW1` pair.
     - The incoming value is compared with the current fact rounded to that precision. Equal means current, and nothing is written. This is not a special case for stick facts; it is how every comparison in `apply_import` is done.
   - **So an XML import never downgrades a stick fact it agrees with.** A stick grid or cue that matches the XML within the XML's precision counts as current (0 writes), and the finer stick value stays.
   - **Real differences (beyond the incoming precision): the import being run wins** (rekordbox is the master, and the run is the newest rekordbox data the user handed over). The change is listed old → new with the old value's source (`RekordboxUsb`, `Rekordbox`, user, analysis), and the dry run shows it first.
   - Cues follow the same rule, together with decision 9's label rule.

   ### Future: selectable grids

   - A beat grid always comes whole from one source. Grids from different sources are never mixed (for example a future Pi analysis grid and a rekordbox grid cannot be combined, not even anchor by anchor).
   - Because facts keep their source (decision 3), the library can hold one grid per source: rekordbox XML, rekordbox stick, future Pi analysis, user edits.
   - Later, the user selects which stored grid is active per track (or a node default). Until that exists, the latest written grid is active, as today (`library_projection` folds Latest).
   - Release 1 does nothing to prevent this: it writes whole grids with their own source and never merges with another source's grid.
9. **Cue names and colours are out of release 1.** An issue is filed on cdj-media for typed PCO2 reading (johlrogge/cdj-media#7).
   - An unlabelled cue matches an existing cue at the same position (compared as in decision 8), whatever that cue's label, so a stick re-import never strips labels that came from the XML.
   - Two different non-empty labels at the same position still differ.
10. **Audio comes along by default.**
    - Files that are New by hash and match nothing by metadata are uploaded and ingested through the existing path (PcmHash dedup, auto-merge) before resolution.
    - AIFF conversions are awaited through `KnownFiles`.
    - Ctrl-C is safe, and running again resumes: resume is re-plan.
    - `--no-audio` skips the upload; those tracks are reported as unmatched.
    - A dry run shows the upload plan (count and bytes).
11. **Safety.**
    - The stick is only ever opened read-only; nothing is written to it.
    - Real (not dry) hardware runs happen only on `mdma-stage2.local`.
    - `CDJ_RB_HW1` is mounted read-only (`-o ro`) for every run and never written.
    - `MDMA_TEST` is used for the export → import roundtrip: importing an MDMA-written stick writes 0 facts.
12. **Tests (ADR-056).** The reader and the planning are pure. Sticks are built in memory with cdj-media's `ExportBuilder::build()`, never `write_to`. The ANLZ lookup is a map from path to bytes.

The pipeline (release 1):

1. **Detect:** `<root>/PIONEER/rekordbox/export.pdb` exists, so this is a stick; otherwise the run is refused (decision 1).
2. **Read:** `pioneer_import` gives tracks, playlists and warnings.
3. **Hash:** `library_scan` with the OS hash cache.
4. **Resolve:** `KnownFiles`, then the ADR-047 ladder for New.
5. **Plan:** matches by tier, skips, the upload plan, grid and cue changes old → new with the old value's source, energy decisions, and the export date. `--dry-run` stops here.
6. **Upload:** unless `--no-audio`; the run waits for `KnownFiles`.
7. **Apply:** `apply_import(…, source: rekordbox_usb_source, precision: stick, enrich: Some(EnergySync with base 0★, not persisted))`.
8. **Report:** as the XML import, plus the new tiers and skip reasons.

## What the library keeps and loses, and what #205 needs

- **Kept today:**
  - constant-tempo 4/4 grids: the first beat in ms and the tempo in hundredths of a BPM. That is exactly the stick's resolution, because `BeatGrid { first_beat_ms: u32, bpm: Bpm }` matches PQTZ's ms and hundredths;
  - cues in ms;
  - track BPM in hundredths.
- **Lost today, in the fact rather than the reader:**
  - **variable-tempo grids:** `MusicValue::BeatGrid` is one constant anchor, documented as such. A variable grid is reported, not written, as for the XML (`TempoKind::Variable`);
  - **non-4/4 and meter changes after the first anchor;**
  - **per-beat positions** beyond what one anchor and a tempo rebuild.
- **#205 follow-up (its own ADR):** a grid fact that holds a tempo map, a list of `(time_ms, bpm hundredths, beat_in_bar)` anchors, written only where a constant grid cannot rebuild every beat within 1 ms. The reader already produces that TempoSet, so #205 changes the fact, `library_projection` and the writer in `apply_import`, not the reader. Until then, release 1 writes what the current `BeatGrid` holds and reports the rest.

## Out of scope

- **Cue names and colours.**
- **Title and artist edits made in rekordbox:** file tags win (ADR-052).
- **Comments, colour labels and play counts.**
- **CDJ history:** ADR-045 Phase C, which will later reuse this reader.
- **Waveforms and artwork.**
- **The tempo-map fact** (#205 follow-up above).
- **Selecting among stored grids** (future).

## Alternatives considered

- **A separate `mdma cdj import` command.** Rejected: it is the same rekordbox import from a different input.
- **Reading a directory without `export.pdb` as XML.** Rejected: a directory that is not a stick is more likely a mistake than an XML import, and XML input is a file.
- **A stick-specific apply.** Rejected: `apply_import` is already source-agnostic. The source and the precision are injected.
- **A new stick model type.** **Not needed now, kept as the fallback.** Today's `TempoAnchor` (f64 seconds, f32 BPM) and `PositionMark` (f64 seconds) hold the stick's ms and hundredths without loss, and the rebuild test proves it for every beat. If the model ever becomes coarser than the stick, or a field the stick has and the model lacks becomes needed, the stick path gets its own type (decision 2's guard).
- **One source for both imports.** Rejected: XML and stick facts could not be told apart, and the precision rule could not say which value is finer.
- **The stick always beats the XML.** Rejected: decision 8's rule (the import being run wins real differences) is accepted instead.
- **Reading the stick inside the component.** Rejected: bytes in, model out keeps it pure (ADR-056).
- **Using the exchange base for sticks.** Rejected: a stick is not an exchange MDMA took part in.
- **Staleness logic for grids.** Rejected: rekordbox is the master; the listing and the dry run are enough.
- **Writing a hash cache or marker on the stick.** Rejected: the stick is read-only, always.

## Consequences

- A DJ with only a stick can import playlists, grids, cues, BPM, key and energy, and bring the audio in.
- Stick and XML grids are told apart by their method; every other rekordbox fact is one source. A later XML import never coarsens a stick fact it agrees with.
- `MatchConfidence` gains "same file (<tier>)", and the report gains "matched by metadata (different file)".
- Energy conflicts from a stick repeat on every run, by design.
- cdj-media has two users, so a pin bump affects both.
- Variable-tempo grids from a stick are read in full but not stored until the #205 tempo-map fact exists.
- Release 2 has to extract the apply policy first.

## Test plan

- `pioneer_import` with in-memory sticks:
  - ratings 0–5;
  - constant, variable and not-4/4 PQTZ;
  - **every PQTZ beat is rebuilt from the TempoSet within 1 ms** (property test over generated grids);
  - **hundredths of a BPM → f32 → `Bpm::from_f32` is the identity** over 2000..=99999;
  - hot, memory and loop cues in ms;
  - playlists in order;
  - a missing or garbage ANLZ keeps the track and gives a warning.
- Directory rule: a directory without `export.pdb` is refused with the message.
- Provenance: both inputs write `rekordbox_source`; stick grids carry `method: rekordbox_stick`, XML grids `rekordbox_xml`; a grid without a method reads as unknown.
- Precedence:
  - an XML grid or cue equal to a stick fact at XML precision writes nothing;
  - one beyond that precision is written and listed old → new with the old source;
  - a stick import over an XML fact compares at stick precision.
- Resolution: Live / Deleted / Purged / New, and same track, different file.
- Energy table: fill, agree, conflict; no exchange file touched.
- Cue labels: an unlabelled cue at a labelled cue's position writes nothing; different labels differ.
- A dry run writes no facts and uploads nothing.
- Roundtrip: a `pioneer_export` build imported writes 0 facts (in memory; then on `MDMA_TEST` on stage2).
