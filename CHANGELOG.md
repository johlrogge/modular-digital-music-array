# Changelog

All notable changes to MDMA are documented here.

---

## [0.69.2] — 2026-12-31

### Fixed

- MP3s and other 44.1 kHz files played scratchy and a third too long; the resampler now takes whole chunks (#315).

---

## [0.69.1] — 2026-12-29

### Fixed

- CI's test baseline includes the node profile crate; the 0.69.0 packages never built.

---

## [0.69.0] — 2026-12-29

### Upgrade note

Use "Update all" on the node so all mdma-* packages are on 0.69.0 together: the console, gateway, library, playback and audio service use new requests (adopting cues, playing a recording on the node) and fail against an older one. Update the CLI with `mdma self-update`. **Re-export an MDMA stick made before v0.69.0 before importing it (#309):** an older MDMA stick re-imports as another grid and moves adopted cues a bar earlier. The next rekordbox stick import re-reads bar 1 from rekordbox's first beat (a dry run on a real stick counted 151 tracks). Run the dry run first, `mdma rekordbox import --dry-run <stick>`, then again without `--dry-run`.

### Added

- **Make rekordbox's cues yours in the editor.** While the cues shown are the import's, `y` (or the button in the editor's head) adopts them: they become your cues, on their beats. Once adopted, `Y` asks first, then goes back to rekordbox's cues. The head says whose the cues are: "cues: rekordbox's" or "cues: yours, from rekordbox · 28 Dec". Opening a track changes nothing.
- **Re-imports keep adopted cues.** A stick or XML import leaves the cues of an adopted track alone and still updates its grid, BPM, key and tags. The summary says "N tracks kept MDMA cues (adopted)", the dry run lists each, and the Drives page reads "kept MDMA's cues (adopted)". After going back, the next import brings rekordbox's cues again.
- **One transport keymap for the deck and the editor.** Arrows step n beats, Shift+arrows a bar and PgUp/PgDn a phrase in both; `,` and `.` change n for both. On the deck `'A`-`'H` jump to a hot cue.
- **Loops in the editor.** `v` starts a selection on the cursor's beat; `mm` turns it into a memory loop and `mA`-`mH` into a hot loop. Loops follow their beats through grid edits, and imported rekordbox loops are drawn too. A trackpad pinch zooms the editor, and the wheel over its overview moves the cursor.
- **Play a recording on the node.** Each recording has a Play that plays it through the node's speakers; the bar says "Playing recording · Back to <track>", and the track you were on comes back when it ends. Listen along follows a recording across its parts without a gap, and the TUI shows its title.
- **Listen along goes from track to track without a gap:** it loads the next track in Up next during the last 20 s.
- **A Back to start button** in every transport, the narrow player bar too.
- The grids-only report says how many beats a stick numbers its beats apart from the shown grid, and how many of your cues that would move.

### Changed

- **Hot cue slots are capitals after `m`, `'` and `d`** (`mA`-`mH` set, `'A`-`'H` jump, `dA`-`dH` delete); a lower-case slot says "Hot cues are A-H". `ml` likes the editor's track.
- Previous restarts the track after its first 3 s. The player bar has one set of controls: the transport is centred, and the speaker button never hides.
- The beat grid editor, the deck's timeline and the Recordings page run on utsikt; the whole console does now.
- An untitled recording is named by its date, as in the CLI and TUI.
- **The beacon takes its data partitions from the node profiles.** It protects every partition whose label is not `boot`, `root` or `var`, binds each wipe to the drive's identity, and offers to wipe a drive the plan does not use, on its own confirmation.

### Fixed

- **Bar 1 is the bar of rekordbox's first beat.** Imported bars and phrases were a bar late on tracks whose first listed beat isn't beat 1; XML and stick imports agree on it, and MDMA's XML and stick exports name it the same way.
- **MDMA's stick lists rekordbox's beats (#308):** a grid whose first downbeat is off a whole ms reads back as the same grid, and a track too short for a beat keeps its tempo.
- The editor's view no longer jumps back to 0:00 while a preview plays without a known position, and the deck's bar and phrase steps no longer go from 0:00 when the node gives no position ("Where the track is isn't known yet").
- The editor steps back to 0:00 past the first beat, bar or phrase.
- **Playback reloads a track paused after mdma-audio restarts (#310)**, at its last position, instead of saying it plays. A refused Play is an error in the source's words, and the track stays paused.
- A load or preview the audio source refuses leaves the audible track playing, and playback no longer stays stuck previewing (#293, #294). A recording whose next part can't load ends there.
- The deck: it keeps the focus when the preview moves to another track; bar and phrase steps move on to the next or previous mark, paused or playing; a seek that never lands no longer moves later steps.
- The console hears library events again, so the catalogue refreshes after a sync or ingest, also after a gateway restart.
- The narrow player bar has its speaker button again, so a muted node can be unmuted (#298).
- A key refused before the editor's timeline loads says why.
- The reboot and missing-ffmpeg errors say their cause.

---

## [0.68.1] — 2026-12-28

### Fixed

- CI installs devenv from its own flake; the 0.68.0 packages never built.

---

## [0.68.0] — 2026-12-27

### Upgrade note

Use "Update all" on the node so the library, gateway and console are on 0.68.0 together: Up next edits use a new library request and fail on an older library. Update the CLI with `mdma self-update`. The console now needs a browser with CSS anchor positioning: Chrome 129, Safari 26 or Firefox 148 or later. Lossless uploads are now stored as uploaded by default. To keep converting them to FLAC, set Settings > Add music > "Store lossless files" to "compressed to FLAC" once.

### Added

- **Choose how lossless uploads are stored (ADR-074).** Settings > Add music has "Store lossless files: as uploaded / compressed to FLAC". The default is "as uploaded", so an AIFF or WAV is listed and playable in about a second instead of waiting for its conversion and everything queued before it. FLAC files already stored are unchanged.
- **Up next: drag to reorder** in the panel, swipe from anywhere in a row (buttons too), and a drag near the window's edge scrolls the page.

### Changed

- **The console's pages run on utsikt (ADR-068, ADR-072).** Home, the library grids and Tracks tab, the narrowing bar and filters sheet, Marked and collection pages, the workbench's library and playlist panes, Up next, the Bin, Find duplicates, menus, confirm dialogs and every Settings page. Library tabs are links to their pages. Recordings and the editor's timeline are not converted yet.
- **Faster ingest (#289).** While nothing plays, the conversion uses every core but one; while a deck, preview or capture runs it stays at most two. The library logs each ingest's phases (queue wait, hashes, encode, checks, budget).
- **Faster Up next edits.** An edit resolves its tracks 1000 at a time instead of asking the library once per row.

### Fixed

- Error statuses and retry advice in the console follow the cause: a service the gateway can't reach for now is told apart from a fault in it.
- A tall menu opens on the side with more room.

---

## [0.67.1] — 2026-12-21

### Upgrade note

Re-run `mdma rekordbox import <stick> --grids-only` to pick up the grids that were previously declined. Do a dry run first: `--dry-run --report grids.tsv`. Use "Update all" on the node and update the CLI with `mdma self-update`.

### Fixed

- **Steady-tempo tracks are no longer declined as variable.** Rekordbox's stick beat positions aren't a clean rounding (up to 0.73 ms off), and its stated BPM can differ from the beat tempo. Grids now fit within 0.75 ms of every rekordbox beat, with exact beats tried first. The beats decide the grid tempo, and the stated BPM stays the label. On a real 869-track stick, 192 copies that were declined now get grids, and no exact grid changed.
- Stick copies of the same track whose grids are within 2 ms of each other count as one grid. The kept copy is noted in the report.
- The grids-only console counts (variable, conflicts) now match the report.

---

## [0.67.0] — 2026-12-20

### Upgrade note

After updating, run the grids-only re-read from the rekordbox stick to get exact beat grids. Do a dry run first: `mdma rekordbox import <stick> --grids-only --dry-run --report grids.tsv`, then run it again without `--dry-run`. Use "Update all" on the node and update the CLI with `mdma self-update`.

### Added

- **Beat grid editor.** Edit cues A–H and memory cues, delete with the `d` prefix, and set loops. A keymap legend shows the keys. Drag or use the wheel to scroll, with the overview following. Click or press space to play/pause.
- **Exact beat grids (ADR-069).** Grids are stored at rekordbox precision (nano-BPM and nanoseconds). `mdma rekordbox import <stick> --grids-only [--dry-run --report grids.tsv]` re-reads only the grids from a stick.
- **USB SSDs as media.** USB SSDs can be used as media. System disks are guarded by device number so they are never offered.

### Changed

- **Waveforms match the rekordbox CDJ-3 look.** Calibrated heights, a two-tone mid band and a 1200-column overview.
- **The console is built from TypeScript with esbuild (ADR-068).**

### Fixed

- Recordings: ZIP handling is safer, uploads no longer time out, and the Saving mark is shown correctly.

---

## [0.66.0] — 2026-12-16

### Upgrade note

Use "Update all" on the node so the audio service, library, console and the mdma-usb plugin are on 0.66.0 together. Update the CLI with `mdma self-update`.

### Added

- **Play without a speaker.** If the node's speaker can't be opened, or stops while a track is loaded, the node keeps playing silently and shows as muted. Position, gapless playback, track ends and play counts keep working, so browser headphones and listen-along still work. The node never switches back to a speaker by itself: unmute, choose a speaker or restart the node to try again (ADR-064 §6).

### Changed

- **Duplicates page: you choose which copies to keep.** Each copy has a Keep switch. Copies you switch off are merged into the first copy you keep, and at least one copy is always kept.
  - The best copy is preselected. If the library can't tell, every equally good copy is preselected.
  - Keeping several copies does not mark them "not duplicates", so they show up again at the next check.
  - Groups come 50 to a page with one "Merge this page" button. The old "Merge all" button is gone.
  - `mdma library dedup` picks the best copy the same way (ADR-013).
- **Rekordbox stick import reads sticks with cdj-media 0.5.0.** Stick problems are reported in cdj-media's wording. Playlists a stick has misplaced are imported at the top level. A "date added" that isn't a date gets a warning.

### Fixed

- The console's progress bar and headphones follow the node's position, so they keep running while the node plays silently.

---

## [0.65.1] — 2026-12-15

### Upgrade note

Use "Update all" on the node so the mdma-usb plugin is on 0.65.1. Update the CLI with `mdma self-update`.

### Changed

- **Faster stick import on a converted stick.** AIFF and WAV files on the stick are now recognised as "probably in the library" by their header (same channels, length within 20 ms of the library track) instead of by file size. rekordbox converts library FLACs to AIFF, often 24-bit and with artwork, so the size never matched and most known tracks were read in full (on prod, 110 of 254 known AIFFs). The metadata must still match exactly one library track first. Each track that is not taken as probable is logged at debug with the reason (ADR-066 amended).
- CI: the coverage baseline keeps each crate's best value. A dip of up to 0.3 points passes with a warning; more than 0.3 below fails.

---

## [0.65.0] — 2026-12-15

### Upgrade note

0.64.0 was tagged but never published (its CI check failed), so 0.65.0 also brings everything listed under 0.64.0 below. Use "Update all" on the node so the library, gateway, console and the mdma-usb plugin are on 0.65.0 together. Update the CLI with `mdma self-update`.

### Added

- **"Check these too"** in the stick import review and `mdma rekordbox import --verify` read the probable tracks anyway.

### Changed

- **Faster rekordbox stick import.** A stick file is read at most once.
  - Files the node has hashed before (same stick, path, size and date) aren't read again.
  - A track whose metadata names exactly one library track, and whose size matches that track's audio in the same format, is treated as "probably the same": its facts are applied and the file isn't read (ADR-066).
  - Everything else is copied once into a hidden staging folder in the inbox, checked there, then kept or deleted.
  - The import card and the node's log show progress per phase with MB/s ("Checking 13 of 75 · 6.1 MB/s · 3 kept, 8 already in the library").

### Fixed

- A damaged hash cache is moved aside (`…/hash-cache.json.damaged`) and started anew instead of being lost silently. Cache saves are flushed to disk.
- A full disk while checking no longer stalls an import; the file is checked on the stick instead.
- CI measured mdma-usb's test coverage differently from run to run, which stopped 0.64.0. It is now the same every run.

---

## [0.64.0] — 2026-12-15

### Upgrade note

Use "Update all" on the node. The library, gateway and console must be on 0.64.0 together for merge refusals to show their meaning (an older gateway strips them, so they show as a plain error). Update the CLI with `mdma self-update`. Merging archives files: the merged copy's file goes to the archive.

### Added

- **Find duplicates in the console, under Library > Manage.** Groups that need your decision come first, with the reason: different purchases, no copy has a purchase id, or a copy is deleted. Safe groups follow. Each copy shows album, added, purchase id, format, bitrate, sample rate, size, plays, marks and playlists.
  - Choose which copy to keep and press Merge. A confirm says what follows: the other files go to the archive; plays, marks and playlist entries follow the kept copy; differing details (tags, BPM, key, grid) keep the most recently set value; every copy's cue points are kept.
  - "Merge all" merges the safe groups. It is disabled while you have chosen another copy in a safe group.
- **Leave single tracks out of a rekordbox stick import on the node.** Every track row in the review has an Import tick and shows its path on the stick. An excluded track gets no audio and no facts. In a chosen playlist its place reads "# missing: … (excluded; rekordbox stick X)". The job summary says how many were excluded. Exclusions are not remembered between imports.

### Changed

- `mdma library dedup` words reasons the same way as the console ("different purchases", "no copy has a purchase id", "a copy is deleted"). `mdma library dedup merge` explains refusals and what to do next.
- A stick import's grid decision only considers the tracks you import.

---

## [0.63.1] — 2026-12-15

### Upgrade note

Use "Update all" on the node. The CLI is unchanged.

### Fixed

- The rekordbox review on the Drives page now shows which choices are selected (playlist mode, Import and First on playlists, kinds, tracks in no playlist). The choices were applied before, they just weren't shown.

---

## [0.63.0] — 2026-12-15

### Upgrade note

**Upgrade the node and the CLI together.** Use "Update all" on the node so the console and the optional mdma-usb plugin are on the same version. The console forwards the new Drives operations and status fields, and an older console refuses them. Update the CLI with `mdma self-update`. The Drives page needs the optional mdma-usb plugin (Updates page → Optional plugins).

### Added

- **Import a rekordbox USB stick plugged into the node, from the Drives page.** Use "Import from rekordbox stick" (or "Import as rekordbox stick" for drives MDMA does not recognise). You get:
  - a plan summary: what is already in the library, what is new, what is broken, and how much audio has to come in;
  - a paged review: all playlists or chosen ones (with a fast-lane "first"), tracks in no playlist (all or none), the kinds to apply (playlists, cues, energy, metadata, audio), and the changes per section;
  - progress while it runs, and "You can remove the stick now" once all audio is copied. Conversions and facts carry on without the stick.
- Nothing starts when a stick is plugged in. Eject or cancel stops planning or importing. The node keeps a free-space reserve while copying.
- `mdma rekordbox export --lossless-format <fmt>` converts only lossless tracks. MP3 and AAC stay as they are.

### Changed

- `mdma export` and `mdma rekordbox export` warn when `--format` turns lossy tracks into AIFF or WAV.
- The CLI's and the node's stick import share one implementation. A reachable library that refuses is reported instead of retried forever. Files the plan can't read count as broken in both.
- CDJ sticks still get lossy tracks as AIFF. Keeping MP3 as MP3 waits for cdj-media support (ADR-045).

### Fixed

- `mdma-cli` built alone no longer fails (missing reqwest `json` feature).

---

## [0.62.0] — 2026-12-14

### Upgrade note

**Upgrade the node and the CLI together.** Use "Update all" on every node and run `mdma self-update` for the CLI and TUI. There are new mute commands and events.

### Added

- **Mute the node:** the speaker icon in the player bar (next to the listen-along headphones) mutes the node's output. The node keeps playing on its selected speaker in silence, so position, play history and output health carry on; ideal with listen-along when the amp should stay quiet. Mute is remembered across restarts. On phones mute is in the full player.
- `mdma playback mute` and `mdma playback unmute`; `mdma subscribe` shows mute changes.

### Changed

- When the audio output is down, the player bar says "No audio output · choose a speaker" and links to Settings → Speakers. The speaker icon no longer links there.
- CI/release: CLI release binaries build only on version tags, and a release is published once master's tests for the same commit pass.

### Fixed

- Playback events from a newer node no longer break older readers' event handling going forward (unknown events are tolerated).

---

## [0.61.0] — 2026-12-14

### Upgrade note

**Upgrade the node and the CLI together.** Use "Update all" on every node and run `mdma self-update` for the CLI and TUI. Several messages between them changed: a new match tier, the stick import protocol and new TrackInfo fields. An older node gets a warning from the new CLI's exports.

### Added

- **Listen along on this device (ADR-064):** the headphones toggle next to Speakers makes the browser play what the node plays, following track, pause, seek and preview.
- **Rekordbox stick import copies audio:** `mdma rekordbox import <stick>` copies the tracks a chosen playlist needs, never ones the library already has (including AIFFs of your FLACs and MDMA's own exports). It applies BPM, key, grid, cues, energy, metadata and My Tags per library track and writes playlists (missing entries as `# missing:` lines, capped at 20).
- Import flags `--only-playlist`, `--first-playlist`, `--orphaned`, `--skip` and `--no-audio`. Ctrl-C exits 130; exit 1 means a track broke.
- **`mdma upload`** recognises an AIFF or WAV of a track you already have (PCM hash) and does not send it again.
- **`mdma recordings import --list [--json]`** and `--take -` (from stdin). `--take` help explains take names.
- Album artist and ISRC now reach the CDJ stick.

### Changed

- **The old "Play locally" track player is removed** from the console. Recordings keep theirs.
- **Exports take tags from the current library values:** the rekordbox XML export and `mdma cdj stick` no longer carry stale year and comment.
- Playlist repair writes short ids. Ambiguous import entries heal themselves after dedup.
- **ACID:** entity reads go through an index (much faster).
- Internal: per-source claims decision (ADR-063), ADR-065, stainless-facts 0.7, cdj-media 0.4.0.

### Fixed

- The ACID fact clock never goes backwards.

---

## [0.60.0] — 2026-12-10

### Upgrade note

Use "Update all" on every node and run `mdma self-update` for the CLI and TUI, together. The search protocol gained relative filters and key queries with `&`.

### Added

- **Rekordbox USB stick import:** `mdma rekordbox import <stick-root>` reads a rekordbox-exported stick read-only (`export.pdb` and analysis), matches tracks by file hash first and then by metadata, and imports BPM, key, beat grids, cues, energy (from ratings) and playlists. A folder without `PIONEER/rekordbox/export.pdb` is refused.
- **Every rekordbox key notation is understood:** classic (with ♯/♭ and enharmonic spellings), alphanumeric (Camelot) and Open Key. A key that cannot be read is named in the report.
- **`mdma rekordbox export --unanalysed`** exports only tracks without a beat grid (for analysis in rekordbox). **`--max-size 20G`** caps an export by total size and reports what is left.
- **`mdma search --unanalysed`** and a console "Analysis" filter.
- Beat grids record how they were obtained (rekordbox stick or rekordbox XML).
- Playlists written by an import keep a `# missing: …` line where a track could not come in.
- **Console BPM filter as centre ± tolerance** (for example 122 ±4 BPM or 128 ±2%, default ±5). `mdma search --bpm 128+-2%` does the same.
- **Console workbench insertion cursor:** the cursor in the playlist follows the selected track. Adding inserts at the cursor and moves past what was added. Escape returns it to the end.
- **Console workbench relative filters:** BPM and key can follow the cursor. They show tracks within tolerance of the midpoint of the two neighbours' BPM and whose key mixes with both. Choose Both, Track before or Track after.
- **mdma-usb** recognises a rekordbox stick when it is plugged in and never registers it. Nothing is ever written to it.

### Changed

- **The rekordbox import (XML and stick)** decides everything once per library track, reports as structured data and shows a progress line on a terminal. A repeated import of the same data reports 0 writes.
- Saved console BPM range filters convert once to centre ± tolerance.
- stainless-facts 0.6.0.

### Fixed

- rekordbox import dry runs counted or listed grid writes the real run would not make (#204, "rekordbox import: grid counts and change lines disagree").
- An unlabelled rekordbox cue no longer replaces the label of the same cue imported earlier.
- Tests no longer leave temp files and sockets behind or fail on slow machines (internal).

---

## [0.59.2] — 2026-12-10

### Fixed

- **Console track list:** the last column now fits the buttons that are always there (heart and more, plus the add/remove button in the workbench) instead of reserving room for the preview button. The preview button shows at the right end of the title while a track previews.

---

## [0.59.1] — 2026-12-10

### Fixed

- **Console track list:** dragging a column divider now follows the pointer exactly and trades width with the column to its right. Before, it jumped or pushed back, because a dragged width only worked as a minimum and title and album shared the leftover space.
- Title is the only column that stretches.
- The icon column shrinks from 236 px to 124 px (168 px in the workbench). The hover quick buttons now appear as icons over the right end of the title.
- Column widths saved under 0.59.0 are reset once.
- Dividers with nothing to trade with are hidden.

---

## [0.59.0] — 2026-12-09

### Upgrade note

Use "Update all" on every node and run `mdma self-update` for the CLI and TUI, together. Clients older than 0.59.0 cannot read a playlist or an upload plan that contains a purged track. The gateway and the library are deployed together (the `mdma-library` package depends on `mdma-gateway`).

### Added

- **Track bin (ADR-055):** "Move to bin" in every track menu and on album and artist pages, at once, with Undo (one Undo for a set).
- **One Bin page at `#/bin`** for tracks, playlists and recordings, with Restore, Purge and one "Empty bin" (irreversible, confirmed with counts and sizes). `#/recordings/bin` redirects to it.
- **Purging a track** (`TrackPurge`) deletes its audio for good and keeps its facts (plays, cues, grid, Bandcamp item, so it is not downloaded again). The tombstone `Purged` is written first, then the files; a half-done purge is finished by a repeat, by `empty` or by a sweep at library start.
- **`mdma bin ls [--kind track|playlist|recording] [--json] | restore <id> | purge <id> | empty --yes`.** An id is resolved across kinds; an ambiguous one is refused with the matches listed.
- **Console routes:** `GET|DELETE /api/bin/tracks`, `POST /api/bin/tracks/{hash}/restore`, `DELETE /api/bin/tracks/{hash}`; refusals carry real statuses (404, 409, 422, 500, 502, 503).

### Changed

- **Playlists are never rewritten by a purge:** a purged track's line shows as "Purged: add the file again to bring it back". The playlists API sends `reason_kind` beside `reason`.
- **Upload and USB import** skip purged files and say why; adding the track's own file again restores it.
- **Dedup** never picks a purged copy as the winner, and a merge into a purged winner is refused.
- **Binning a binned track again** changes nothing and succeeds, so one Undo always restores.
- **Compatibility:** `TrackState` and `EntryError` decode an unknown value (`Unknown`, `Other`), so the next new reason does not break older clients.
- The old `library track delete|restore`, `playlist bin …`, `playlist rm` and `recordings …` commands still work as aliases.

---

## [0.58.1] — 2026-12-08

### Fixed

- 0.58.0 was tagged but never published (a coverage check failed in CI); 0.58.1 is the same release with the missing matcher tests.
- The rekordbox words-match rung now skips a candidate whose longest word is under 3 characters.

---

## [0.58.0] — 2026-12-08

### Upgrade note

Use "Update all" on every node, then `mdma self-update`. Both are needed: the new `mdma upload` requires a node on 0.58.0 and an older node refuses it.

### Added

- **`mdma upload` over HTTP (ADR-046 slice 3, Accepted):** sends only the files the node does not have (the plan of `--dry-run [--list]`) and ingests each as it lands. Single files and ZIPs go the same way. SHA-256 checked, retries, a stalled transfer times out, stops on a full disk. Progress on stderr, summary on stdout, exit 1 if any file failed.
- **Console:** resizable track list columns (drag a header edge, remembered per list, double-click resets); hover shows full titles.

### Changed

- **Console (ADR-040 amendment):** every track list (library, Up next, albums, artists, Marked, playlists, the playlist editor) is one `trackList` component and looks and works the same. Up next shows BPM, key and energy and has the full track menu. The drag handle is always on the left. In narrow windows columns drop out by priority, action buttons become icons and compact rows wrap titles to two lines.

### Fixed

- The rekordbox import also matches library tracks whose artist/title split differs (e.g. "Label – Artist" / "Title" vs "Label" / "Artist – Title") or whose title is a file name with no artist, when the words and the duration (±2 s) agree (ADR-047 amendment).

### Removed

- **`mdma upload`:** `--ssh-key`, `--ssh-user` and `--inbox-dir`, and scp. Old command lines get a usage error.

---

## [0.57.0] — 2026-12-08

### Upgrade note

Use "Update all" on every node, then `mdma self-update`.

### Added

- **Service facts (ADR-053 S3):** the library accepts dotted service fact kinds over IPC (up to 64 KiB each) and stores them. Fact values in ingest, write, retract and dedup leftovers are read as open values. The gateway passes unknown facts through unchanged.
- **Rekordbox import report:** lists every beat grid changed or kept, old to new, with the reason, and reports conflicts.

### Changed

- **CDJ sticks:** waveforms are taken from the mono sum (L+R)/2, as rekordbox draws them, and match rekordbox's much more closely (cdj-media 0.2.0; large waveform height error 1.81 to 0.36 on 92 tracks). `mdma waveform analyse` always writes mono-sum envelopes.
- **Rekordbox is the master for beat grids** (ADR-005 amendment): the import takes rekordbox's grid.
- **Library:** a fact kind from a newer mdma is refused with UnknownFactKind (409 in the console); a malformed one gets InvalidFact (422).

### Fixed

- A rekordbox grid at 0.000 s / beat 1 is no longer skipped as an old MDMA placeholder.

---

## [0.56.0] — 2026-12-08

### Upgrade note

Use "Update all", then `mdma self-update`.

### Added

- **CDJ sticks:** real calibrated waveforms (cdj-media 0.1.2), 240x240 JPEG artwork, BPM for tracks without a grid, keys in Camelot by default (`--key-notation`), a working INFO screen.
- **USB drives in the console:** a Drives menu entry (ready, copying, waiting for OK, attention), import into the inbox with plan/start/cancel/dismiss, eject per drive ("Ejected, safe to remove"); USB sticks are powered off on eject, card readers only unmounted.
- **Console plugins:** optional plugins bring their own console UI (Record panel from mdma-capture), an "Optional" badge on Updates, and a Content Security Policy.
- **CLI:** `mdma usb import`, `mdma usb eject`, `mdma upload --dry-run` (upload by diff), `mdma library dedup --deep`.
- **Library:** WAV stored as FLAC; AIFFs with TXXX BPM/key convert to FLAC; known tag fields read the same from AIFF/ID3, FLAC, MP4 and APE; purchases absorb identical uploads in dedup.
- **stainless-facts 0.5.1:** readers tolerate unknown fact kinds from newer versions.

### Fixed

- Bandcamp single-track purchases already in the library are no longer downloaded again.
- The rekordbox matcher handles tracks with an empty artist.

---

## [0.55.0] — 2026-12-06

### Upgrade note

Use "Update all". Then install the CLI from Settings > System > Command line in the console.

### Added

- **Folders in the inbox (#189):** the inbox reads subfolders, so you can drag whole Artist/Album folders onto the mdma-share network drive. Tracks show with their path (`Artist/Album/01 Track.flac`); hidden files and links are skipped, and emptied folders are removed after ingest.
- **CLI from the console:** Settings > System > Command line installs `mdma` and `mdma-tui` on your Mac or Linux machine with one command, just for you (no password) or for all users. It is pinned to the node's version and remembers the node.
- **`mdma self-update`:** updates `mdma` and `mdma-tui` to the node's version (or `--latest`), verified against the release's SHA256SUMS. In the TUI, press `U` or type `:update`.
- **Rekordbox page:** Settings > Library > Rekordbox walks through exporting your collection from rekordbox, importing it into MDMA (cues, beat grids, ratings as energy, playlists) and reading MDMA's export in rekordbox.

### Changed

- **Installer:** `install-mdma.sh` takes `--prefix DIR` and `--node NAME`.

### Known issues

- #195: a folder in the inbox is left behind when you delete its last non-audio file (such as a cover) after the audio is gone.

---

## [0.54.1] — 2026-12-06

### Hotfix — 0.54.0 never published

0.54.0 was tagged but never published: CI's test baseline caught a coverage drop in mdma-bdd, because the new `QueueNow` arm of the playback simulator was untested. 0.54.1 adds simulator tests and carries all of 0.54.0 unchanged.

### Upgrade note

As for 0.54.0: use "Update all". The console needs mdma-gateway and mdma-playback 0.54; Update all installs them together. To get the network drive, install mdma-share from the console's optional plugins.

---

## [0.54.0] — 2026-12-06

### Upgrade note

Use "Update all". The console needs mdma-gateway and mdma-playback 0.54; Update all installs them together. To get the network drive, install mdma-share from the console's optional plugins.

### Added

- **mdma-share (new optional plugin):** the node as a network drive for Macs (SMB2.1+, shown in Finder's sidebar). The "inbox" share takes files like a console upload (then Ingest all); "music" serves the Artist/Album tree read-only. Guest access on the local network (#189).

### Changed

- **Play now anytime:** the console always offers Play now and it always plays, also while a track plays, is paused or a preview runs. The set goes first in Up next and the rest stays. A plain click or Enter never plays; use the row quick button or Shift+Enter. Playback gets an atomic QueueNow command (amends ADR-031).

---

## [0.53.0] — 2026-12-05

### Upgrade note

Use "Update all". To record on the node, install mdma-capture from the optional plugins; it now pulls in mdma-usb >= 0.53.0.

### Added

- **Recording on the node:** finished mdma-capture sessions are taken into the recordings library by mdma-usb automatically: one recording with its parts. The spool is removed only after every take is verified. A sweep runs at start and every minute.
- **Console Record panel:** input, rate and depth, meters, clips, clock verdict and Stop. Shown when the mdma-capture plugin is installed.
- **Console Listen:** play a recording in the browser with seeking. Near-gapless joins between parts; no transcoding on the node.
- **Panel protocol:** the ADR-023 v1 panel protocol and the no_std `panel_protocol` component.

### Changed

- **Playback events name their deck** (ADR-017); `mdma subscribe` shows it.
- **hicli 0.9.0:** usage errors end with the command's usage line and a did-you-mean.

---

## [0.52.0] — 2026-12-05

### Upgrade note

Use "Update all": gateway, library and console must update together. The package pins enforce it: mdma-usb requires mdma-library >= 0.52.0, and mdma-console, mdma-library and mdma-capture require mdma-gateway >= 0.52.0. Back up `/metadata` first: the library migrates covers on its first start.

### Added

- **Recordings page in the console:** lists recordings with cover and metadata. Edit details and cover, export with a preset and download, bin with Undo, restore (also from the card), purge and empty (#174).
- **mdma-capture (new optional plugin):** records a USB audio interface on the node as WAV parts at the Tascam's 2 GB cap, with a bit-exact clock verdict. `mdma recordings record start|stop|status|inputs` (ADR-044, #177). Adopting a capture into the library comes later.
- **Beacon:** provisioning takes several SSH public keys, one per line, strictly validated. The serial console works on the Pi 5 debug connector (ttyAMA10, 115200) with a login prompt (#186). An optional local console password for admin (serial console and screen only; stored as a SHA-512 crypt hash). sshd is enforced key-only: PermitRootLogin, PasswordAuthentication and KbdInteractiveAuthentication are set to no at the top of sshd_config.

### Changed

- **Covers:** one content-addressed store under `/music/covers`. Existing covers are migrated when the library starts. `mdma library covers sweep` archives unused ones (ADR-042, #173).
- **Long writes:** recordings writes (metadata, bin, purge) that take longer than 60 s no longer fail through the gateway. Clients state a reply budget and the gateway honours it up to 10 minutes (#181, #182).
- **CLI and TUI** read their environment once (ADR-043); hicli 0.8.1.

---

## [0.51.0] — 2026-12-04

### Upgrade note

mdma-usb now requires mdma-library 0.51.0. "Update all" keeps them together.

### Added

- **Delete a recording:** `mdma recordings delete <id>` moves it to the bin. `mdma recordings bin` lists the bin. `mdma recordings restore <id>` brings a binned recording back.
- **Purge:** `mdma recordings purge <id>` and `mdma recordings empty --yes` delete the audio for good: the takes no other recording uses, the exports and the render masters. Covers and facts stay. Both print how much space was freed. Restoring a purged recording works only if the original card still holds the files.

### Changed

- **Import:** a card import skips binned and purged recordings and lists what it skipped.
- **Ids:** `mdma recordings list` labels each recording's id (`id 23120632`), and the set/export help says where the id comes from.
- **Docs:** measured import speed is recorded in ADR-039.

### Fixed

- Render masters are kept one per recording, and old ones are collected (#172).

---

## [0.50.1] — 2026-12-03

### Changed

- Peak normalization now only raises the level, never lowers it. A recording whose peak is already at or above the target is exported bit-exact: left exactly as recorded (0 dB, no dither).
- The default peak target is now -1 dBFS, not -3.
- `mdma recordings export` says "Level unchanged (peak already at or above -1 dBFS)" instead of a gain when nothing was applied.

---

## [0.50.0] — 2026-12-03

### Upgrade note

mdma-usb now depends on ffmpeg. "Update all" pulls it in.

### Added

- **`mdma recordings export <id>`** writes one file from a recording's parts, joined sample-exactly and normalized (peak -3 dBFS by default; `--normalize none|peak|peak:<dBFS>`), then converted, tagged with title, artist, date, genre, description and cover, and downloaded with resume. Formats are `--format flac|wav|aiff|mp3`, with `--rate`, `--depth` and `--bitrate`. The default is FLAC at most 48 kHz/24-bit, which suits SoundCloud. It warns when a file would exceed SoundCloud's 4 GB limit. The render runs on the node at background priority, never alongside an import, and is cached, so asking again is instant. Ctrl-C stops the render, or keeps a resumable part during the download.
- **`mdma recordings set <id>`** with `--title`, `--artist`, `--genre`, `--date`, `--description` and `--cover FILE` stores metadata as facts. The cover (JPEG or PNG, at most 20 MB) is uploaded to the node. `mdma recordings list` shows the title.
- **MP3 export** at 320k CBR, shared by track and rekordbox export.

### Changed

- **Export quality** (track, rekordbox and recording export): cover art and date/genre/comment tags are written, resampling is high quality, and dither is applied only when the bit depth is reduced.
- **Track exports of 88.2 kHz sources** now give 48 kHz instead of 44.1 kHz.
- **Track and rekordbox downloads** stream to disk and resume an interrupted download (ETag/If-Range).

### Fixed

- Non-ASCII file names work in downloads.

---

## [0.49.0] — 2026-12-03

### Changed

- **Faster recordings import.** The next take is copied from the card while the previous one is encoded and stored. On a full 2.1 GB part this is expected to drop from about 207 s to about 105 s with nothing playing, and from about 302 s to about 170 s while playing (measured before the change). Playback keeps priority: one flac thread and serial checks while a deck plays, full `-j` while idle, and back to full at the next take after pausing. The card is given back as soon as the last copy is done.
- **CLI import view** shows "take ~X left · all ~Y left" ETAs and an "(N encoding)" count while copying. Every hint keeps an explicit `--node`.

### Added

- **`mdma recordings import --take <file>`** imports one recording, meaning every chained part of the recording that contains that take, without importing the rest of the card. An older node refuses the request instead of importing everything. Resume hints repeat `--take`.

### Fixed

- The card is re-identified after a re-insert or a USB mode toggle on the recorder, so imports are no longer refused afterwards (#170).

---

## [0.48.0] — 2026-12-02

### Upgrade note

mdma-usb and mdma-library now require flac >= 1.5. "Update all" pulls it in.

### Changed

- **Faster recordings import.** The file hash and audio fingerprint are taken during the copy from the card. flac runs without `--verify`, because the rebuild check is stronger (ADR-037). The FLAC checks run in parallel. The staged WAV is no longer synced, and kept WAVs are re-hashed before storing (ADR-039 section 5).
- **Playback keeps priority.** flac uses several cores (`-j N`, cores - 1) when nothing is playing. While a deck plays (preview included) or playback is unreachable, it uses one core and runs the checks one at a time (ADR-039 section 5.7).
- **`mdma recordings import`** shows the copy speed of the current take (it was underreporting) and the ETA from the overall rate. `--stop` says a copy in progress is abandoned and its partial file cleaned up, and an encode in progress finishes.

### Added

- **`mdma-usb --playback-socket`** sets the playback socket used to detect playing decks. The default is `ipc:///run/mdma/playback.sock`.

### Fixed

- Two flaky tests, and the test baseline check now names failed or crashed tests.

---

## [0.47.0] — 2026-12-02

### Upgrade note

No upgrade steps are needed beyond "Update all".

### Changed

- **`mdma recordings import`** prints a line as each take completes, including the last, for example `stored <file>  FLAC 1.3 GB  5m31s`. When several takes finish between updates it adds "(and N more)".

### Added

- **Import timing in the mdma-usb log.** For each take the log records how long each phase takes (copy, the encoder's checks, promote and facts), with MB/s. This is for measuring before the import speed work.

---

## [0.46.0] — 2026-12-02

### Upgrade note

mdma-usb, mdma-library and mdma-gateway must be updated together. "Update all" does that. mdma-usb now depends on flac >= 1.4.

### Added

- **Recordings import (ADR-039).**
  - A registered Tascam DR-40X card in storage mode can be imported with `mdma recordings import [--device] [--status] [--stop]`. It runs on the node with progress and ETA, and Ctrl-C detaches.
  - Each take is copied to NVMe staging, encoded and verified to FLAC (the WAV is kept if encoding is refused), and stored under `/music/recordings/takes`. Facts go to the recordings layer.
  - Split files are grouped into one recording. Re-runs import only new takes. A pulled card stops cleanly. The import runs at idle priority.
  - `mdma recordings list [--json]` lists recordings by recorder-clock time, with parts, lengths and sizes.
- **`mdma usb register ... --profile`:** cards carry a recorder profile. DR-40X is the default.

### Changed

- **Sizes** from 1 GB up show one decimal, for example "31.9 GB".
- **Encoder** accepts WAV as well as AIFF.

### Fixed

- **#158:** playback survives audio source restarts, at startup and later. The library waits up to 30 s for ACID at startup.

---

## [0.45.0] — 2026-12-01

### Upgrade note

mdma-usb requires mdma-acid, mdma-library, mdma-gateway and mdma-admin ≥ 0.45.0. Run "Update all" first, then install the plugin.

### Added

- **Optional plugins.**
  - The Updates page lists optional plugins (packages tagged `mdma-plugin` from the MDMA repository) with an Install button.
  - Install uses the same root helper, lock and progress as "Update all".
  - Refusals are 422 with the reason. Progress and failures are worded per job (update or install).
- **mdma-usb: USB sources and recordings (first slices).** An optional plugin. Nothing is imported yet.
  - Detects removable USB media.
  - mdma-admin mounts it read-only (vfat/exfat, under root-owned `/run/mdma-usb`).
  - Identifies the Tascam DR-40X and groups its split files into recordings.
  - CLI: `mdma usb devices` and `mdma usb show <device>`.
- **Named fact logs (ADR-038 L1).** ACID and the library can keep a separate log per layer (`/metadata/layers/<name>/`). The owned log is unchanged and old messages are byte-identical. Replies name their log, so an old ACID or gateway is detected.

### Changed

- **Console JS** budget is raised to 184 KiB, and the JS is type-checked (JSDoc and `deno check`, a CI gate).
- **CI:** file-store tests run under the production profile.
- **"Check for updates"** takes the update lock.

---

## [0.44.0] — 2026-12-01

### Upgrade note

**A node on 0.43.0 or older must install mdma-console 0.44.0 once with `xbps-install`**, because the old console cannot update itself. See `RELEASING.md`.

### Added

- **Console Updates page works on the node** (#154, #155).
  - The console (user `mdma`) gets a single root-owned helper, `/usr/libexec/mdma/mdma-pkg`, through a sudoers drop-in shipped in the mdma-console package.
  - One "Update all" action replaces the per-package updates. It updates xbps, then every installed MDMA package, in one transaction (ADR-004).
  - It runs detached, so the console restarting itself mid-update no longer interrupts it.
  - Failed or interrupted updates are shown with the log tail.
- **Add music:** remove or ingest single inbox files.

### Changed

- **Bandcamp:** only in-flight downloads count as active. An expired cookie is warned about once.
- **Tests** are deterministic: the playback engine is stepped by hand, proptest seeds are fixed, and the stub server race is gone.
- **CI:** coverage baselines come only from CI and record their commit. Local coverage checks only warn.
- **Package verification** checks root ownership, the sudoers syntax and the helper's argument refusals.

### Fixed

- A failed index sync is an error, never "No updates".
- The stray "null" on the Updates page is gone.

---

## [0.43.0] — 2026-12-01

### Upgrade note

**BREAKING.** `GetStatus` is replaced by Purchases `GetQueueStatus` in the source protocol. Upgrade all mdma-* packages together, by name.

### Added

- **Bit-perfect playback (ADR-041).** A track plays at its own sample rate when the output supports it, and is resampled otherwise. `mdma playback get-output` and `set-output` show the stream rate and whether it is bit-perfect or resampled. The mdma-audio package ships a PipeWire allowed-rates config.
- **AIFF ingest.** AIFF files are converted in the background to verified lossless FLAC, keeping metadata. Conversion outcomes are reported.
- **Self-describing sources.** Sources answer Describe with their capabilities and config. Bandcamp owns its config through Get/SetConfig. The console has generic `/api/sources` routes.
- **Test and coverage baseline** that may not regress (`quality/README.md`).
- ADR-038 (library layers) and ADR-039 (USB sources and recordings) are proposed. The layer is named "recordings".

### Changed

- **Purchases `GetQueueStatus` replaces `GetStatus`** (breaking, see the upgrade note).
- **The gateway relays source requests and replies raw.**
- **Console:** one error wording and one poller across all views (ADR-040 step 1), test-friendly init seams, and Swedish sort order.
- **CI:** coverage baselines come only from CI's measured artifact, never from a local run.

### Fixed

- Switching audio outputs no longer plays at the wrong speed.
- Restoring the playback queue drops entries with invalid sources instead of rejecting the whole queue.

---

## [0.42.0] — 2026-11-20

### Upgrade note

**Units provisioned before 0.26.1 must run `migrate-bootfs` before `xbps-install -Su`** (#65, #128). Skipping it bricked prod on 2026-11-19.

### Added

- **Console Settings pages.** Speakers, Theme, Add music, Bandcamp, Updates, About and Advanced are all in the new console.
- **rekordbox import `--report FILE`.** Writes a TSV of unmatched, ambiguous, weak, shared, placeholder-grid, variable-tempo and grid-conflict tracks, plus playlist drops, skips and name collisions. Works with `--dry-run`.
- **Tag keys in any notation**, and the standard ID3 `TBPM`/`TKEY` frames, become BPM/key facts on ingest.
- `mdma fact` accepts every key notation.
- devenv: picocom for the Pi serial console.

### Changed

- **The classic console page is removed.** `/classic` redirects to `/`. The console no longer makes Google Fonts requests.
- **rekordbox export**
  - 16-bit sources stay 16-bit in AIFF/WAV.
  - XML `BitRate` and `SampleRate` are read back from the exported file.
  - AAC/M4A trailing encoder padding is trimmed.
  - AIFF writes ID3 `TBPM` (integer) and `TKEY` (short form, e.g. Abm) and drops duplicate source BPM/key tags.
  - The stored MDMA beat grid is exported as `TEMPO`, and no `TEMPO` is written without a grid. ADR-005 is amended: MDMA owns grids on export.
- **rekordbox import**
  - Tonality is accepted in every notation (Camelot, Open Key, Abm, C…).
  - Multi-anchor grids that drift become no grid instead of a truncated one.
  - One grid choice per library track when rekordbox holds duplicates.

### Fixed

- The old placeholder `TEMPO` is never written on export, and placeholder grids from old MDMA exports are skipped on import.
- Accented file names in `Location` decode correctly on rekordbox import.

---

## [0.41.0] — 2026-11-19

### Added

- **Bandcamp playlist picker in the console.** Pick from your Bandcamp playlists when linking a local playlist, and choose "New playlist" from an unlinked Bandcamp playlist.
- **"Add to playlist ›" in the track menu.** A partial add skips duplicates and offers Undo.
- **Unlink from Bandcamp:** a menu item, and `DELETE /api/playlists/:name/link` (#123).
- **Exact `DurationMs` fact.** `mdma library identity backfill --duration` fills it in for existing tracks, and the console timeline uses it.
- **Console Settings pages.** Settings is split into Playback, Library and System. The new Speakers page picks the audio output; the theme is Dark or Light, and key notation lives here too.
- **The full player shows album, BPM, key and duration** under the title.
- **ADR-035 accepted** (service-owned facts on library subjects). Planned, not implemented.

### Changed

- Ambiguous Bandcamp matches add every candidate track instead of skipping the entry.
- `mdma rekordbox import --enrich` builds the beat grid from the first TEMPO: it is anchored on the true downbeat (`Battito`), takes the BPM from the TEMPO element (average BPM only as fallback) and beats per bar from `Metro`. Importing again retracts the superseded grid, which is how grids already in the library are corrected.

### Fixed

- A Bandcamp link whose playlist no longer exists is pruned, and (re)linking always starts a fresh sync base (#123).
- `mdma rekordbox export` wrote `BitRate` and `SampleRate` as 0. It parsed the display strings ("1411 kbps", "44100 Hz") as numbers; it now takes both from the track's projected audio properties (#122).

---

## [0.40.0] — 2026-11-18

### Added

- **Playlist bin** (ADR-033). Deleting a playlist moves it to a bin, with Undo. A Bin view at `#/bin` offers Restore, Restore as…, Purge and Empty bin; only Purge and Empty ask for confirmation. CLI: `mdma playlist rm` now bins and prints the bin id, plus `mdma playlist bin ls|restore|purge|empty --yes`.
- **Energy in the console.**
  - A per-view From/To filter, an Energy column, and energy sorts.
  - Set or clear energy per track or for every narrowed track, with Undo.
  - `mdma search --energy` uses the same shared check.
  - Blanks now sort last in every column.
- **Rekordbox rating ↔ energy** (ADR-034).
  - `mdma rekordbox import --enrich` merges star ratings into energy (energy = stars × 2) with a three-way merge against the last exchange. Local changes win.
  - Export writes the stars back.
  - A per-node state file lives in `~/.local/state/mdma/rekordbox-exchange.json`.
  - Run import before export.
- **Bandcamp playlist sync** (ADR-032).
  - Link a local playlist to a Bandcamp playlist from the playlist page, then Sync.
  - It is a one-way three-way merge: your local deletions, additions and order changes win, and Bandcamp's adds, removes and moves are applied.
  - It runs as a background job, shows progress, and ends with a toast with counts and Undo.
  - Pending tracks are listed.
- **Preview timeline.** Bar lines are red, and Shift+←/→ jumps to the previous or next bar.

### Changed

- Console clear removes energy from every source, rekordbox included.
- The console JS budget is 73 KiB.

### Known issues

- #121: an untagged track exported to rekordbox can't be matched on re-import.
- #118: `rm` refuses a playlist file that isn't valid UTF-8.
- Renaming, deleting or binning a linked playlist doesn't update its Bandcamp link yet.

---

## [0.39.1] — 2026-11-18

### Fixed

- Upgrading from 0.38 or earlier no longer empties the playback queue. Playback looks up the short track IDs older versions saved through the library at startup, keeping the order. The original file is kept as `/metadata/queue.json.rejected`, and any entry the library can't resolve is logged and dropped.

---

## [0.39.0] — 2026-11-18

### Added

- **Console playlist workbench.** Browse and narrow the library and add tracks to a playlist in the same view. Clicking a workbench row previews it; clicking the previewing row toggles pause and play, and Back ends the preview and resumes what was playing. The previewing row expands into a timeline with cues, bar lines, beat-step skipping and keys; click it to seek, snapped to the beat (hold Alt to place freely). Seek also works in the main player. Playlists are listed in the left rail, you can create a playlist from the console, and playlist rows show a cover mosaic of their tracks.
- **"Replace queue"** in track and collection menus replaces Up next with the set and leaves the playing track alone.
- **Marks and hearts in the console, with macro marks.** Heart a track to apply the default "liked" mark. Macro mark buttons apply a named mark (Shift+1, Shift+2, ...); they are configured on the node and default to "banger" and "opener".
- **Key notation setting.** Show keys as Musical, Camelot or Open Key; the choice is stored per browser (localStorage).
- **Row keyboard navigation.** Move between rows with ↑/↓ or `j`/`k`.
- **Mix-well key filter.** `8A+-2` steps round the Camelot wheel in one letter (Straight), a `d` suffix allows any path (`8A+-2d` also takes 7B and 9B), and `,+7` adds a power jump (`8A+-1,+7` adds 3A). Works in the console's narrowing and in `mdma search --key`.
- **Local reads from the client replica** (ADR-030). `mdma search` and other reads use the replica through the shared `library_projection::search`.

### Fixed

- **The library repairs covers at startup.** It finds cover facts whose file is missing or empty and re-extracts the art from the track into the same path. It also extracts art for tracks that have no cover fact.
- **The gateway no longer hangs on the NNG callback thread** (#113).

---

## [0.38.3] — 2026-11-15

### Changed

- **The README opens with an Install section.** It gives the curl installer, `mdma node select` and `mdma ping`, and says to remove an old cargo-installed CLI first.

---

## [0.38.2] — 2026-11-15

### Fixed

- **The curl installer ends with next steps that work.** It now suggests `mdma node select` and `mdma ping` instead of exporting `MDMA_NODE`, warns when the install directory is not on `PATH`, and prints shell completion setup for zsh, fish or bash. The README shows zsh and fish completion setup next to bash.

---

## [0.38.1] — 2026-11-15

### Fixed

- **The portable Linux CLI build links again, so release tags publish the CLI tarballs.** With target equal to host, cargo-zigbuild hid devenv's linker from build scripts, which then fell back to the toolchain's broken rust-lld wrapper; and a pre-set devenv linker made the target link against nix glibc. `just cli-linux-portable` now gives build scripts the devenv linker and lets zigbuild link the target (glibc ≤ 2.31, no /nix paths). v0.38.0 has no GitHub release assets; 0.38.1 is the first.

---

## [0.38.0] — 2026-11-15

### Added

- **`mdma plays HASH|-` and `mdma plays --recent N` show play history from the local replica,** including plays inherited from merged duplicates (#99).
- **CLI binaries are published as GitHub release assets.** Each `v*` tag attaches `mdma-macos-arm64.tar.gz`, `mdma-linux-x86_64.tar.gz` (portable, glibc 2.31) and `SHA256SUMS`. `scripts/install-mdma.sh` (macOS arm64 and Linux x86_64) installs from them with only `curl`, `tar` and `shasum`, checks the checksum, and takes an optional `vX.Y.Z`; it no longer needs the `gh` CLI or a login, and releases do not expire like Actions artifacts. `install-mdma-macos.sh` forwards to it.
- **`mdma replica`: a local copy of the node's fact log** (ADR-021 phase 4), kept under the user's cache directory. `replica status` shows it, `replica reset` deletes it, and a hidden `replica sync` fills it (and probes playlist and source names) with verified, resumable reads. A second `replica reset` of a node with no replica now says there is nothing to reset and exits 0.
- **Shell completion from the local replica** (ADR-021 phase 5): mark names, playlist names, source names, and artists, titles, albums, labels, genres and styles for the `search` filters and query complete from a snapshot built after each sync, with no network call and in a few milliseconds. A background `mdma replica sync --quiet` is started, detached, when the replica is more than 30 s old (backing off to 5 min after failures) and after commands that write; nothing syncs inline. Fact lines this client cannot read (a newer node) are kept, left out of completion, and counted in `replica status`.
- **ACID fact log has an identity and `ReadStream` can pin the last line a client has** (ADR-021 phase 3), so a rewritten or replaced log answers `StreamDiverged` instead of looking like "nothing new". The gateway re-serialises typed ACID requests, so a mismatched gateway/ACID deploy fails closed (pinned reads report "node too old" instead of appending unverified lines); upgrade them together for availability, not correctness.
- **`mdma library dedup` finds and finishes unfinished merges.** A merge by an older release could leave its loser with live facts (a `HasAlbumArt` from 0.1.0, say), so it was still listed as a track. The dry-run now lists such losers with their leftover facts under "Unfinished merges"; `--apply` finishes them like a merge (marks and plays carry to the winner, every leftover fact is retracted, chains of unfinished merges converge) and leaves the groups that need confirmation alone. The projection knows them from the log's order, not from timestamps.

### Fixed

- **The TUI uses its own theme colours on every terminal:** all colours come from its theme, the frame paints its own background, and terminals without truecolor get a 256-colour mapping. `MDMA_TUI_COLORS=truecolor|24bit|256` overrides the detection (see `mdma-tui --help`); set it when `COLORTERM` is not forwarded, for example over SSH.
- **A track a merge has replaced is no longer given new facts.** The startup Format and cover-art backfills and the identity backfill skip a loser that a `Replaces` fact retired while it was live, so they no longer revive it. A track that was ingested again after its merge is not affected, and a later merge no longer claims it.
- **Retracting a track's file path now clears it** in the library index, so a track that outlives a merge no longer keeps a file it lost.

### Changed

- **The gateway refuses ACID writes (`WriteFacts`/`RetractFacts`) and forwards only reads.** Write through the library service.

---

## [0.37.0] — 2026-11-14

### Fixed

- **Bandcamp `check-item` and `check-updates` now read the live track count from the download page** (`track_count` for albums, 1 for single tracks). The count used to be always 0, so stale items were never found. When the count can't be determined, `check-item` reports an error instead of OK.
- Release years from Bandcamp download pages are now parsed.
- **The gateway handles requests concurrently and no longer resends a request.** A slow request no longer blocks the others, and a request that timed out is not sent twice.
- **Merges keep plays, and `library track replace` carries facts like a merge** (ADR-017 phase 0). A merged-away track's plays and carry are kept.

### Added

- **Client-owned fact sources (ADR-020).** The library is source-agnostic: the client states the source of each fact, with an origin kind it owns. Rekordbox imports are written as `mdma` / `Rekordbox` and uploads as `mdma` / `Upload`.
  - `mdma fact retract --origin <ORIGIN>` names the origin to retract, for example `--origin Rekordbox` or `--origin Upload`.
  - A retract that matches nothing is reported as `NothingToRetract`, not as success.
  - Lines that fail to parse are counted, and the count is shown in library status. Each load logs one summary warning.
  - **BREAKING for old CLIs:** a CLI from before this release does not understand `NothingToRetract`. Upgrade the CLI together with the node.
- **The library stamps the facts it writes with the release version.**
- **Bandcamp `check-updates` runs as a background job** on the node, like playlist import. It handles Bandcamp rate limits instead of failing the whole run.
- **Shell completions for the devenv shell:** `mdma-completions` in devenv provides the CLI completions.

- **Marks (ADR-016 phases 0-1).** A bookmark is now the default mark, "liked". Named marks such as "banger" or "opener" sit beside it.
  - `mdma mark [NAME]` and `mdma unmark [NAME]` act on the hashes piped on stdin. Run from a terminal without a pipe, they act on the playing track. A pipe with no hashes is an error ("No hashes provided on stdin."). (Superseded below: stdin is now read only with `-`.)
  - `mdma marked [NAME]` lists tracks with that mark, or with any mark when NAME is left out. `mdma marked liked` lists only the default mark.
  - Mark names are lowercase, 1-64 characters, with no control or invisible characters. "liked" is reserved for the default mark.
  - Marks written before this release, with scopes that are not valid names, are still read, and `marked` lists them. They can't yet be removed from the CLI; removal is a planned follow-up.
  - New library requests: `ListMarked { filter: Any | Only(mark) }`, `WriteMark` and `UnmarkTrack`. `UnmarkTrack` retracts every live entry of the mark, each with its own source.
- **TUI:** `b` marks the playing track "liked". It reports "Marked liked" or "Already marked liked".
- **Hashes on stdin with `-`, for every command that takes track hashes:** `get <HASH|->`, `facts <HASH|->`, `fact add|retract <HASH|-> --field F --value V`, `library track delete|restore <HASH|->`. Each hash is acted on once (fact, delete, restore), one `<short-hash>  <outcome>` line per track on stdout. A track that fails (not found, or a retract that matched nothing) is reported on stderr with its hash, the rest still run, and the exit code is 1. `library dedup merge` and `library track replace` stay explicit: the winner/old hash matters.

### Changed

- **A retract matches value and source identity (ADR-018).** Source identity is the tool plus the origin kind; version and origin details no longer count. This amends ADR-004.
- **mdma-cli is on hicli 0.7.** Argument errors name the flag, closed sets of values are listed as `Choice`s, and completions know them.
- **BREAKING: stdin is read only when `-` is given.** Over ssh, stdin is open but never sends EOF, so commands that waited for it hung. This supersedes the stdin and TTY behaviour described in the entries below.
  - `search [QUERY] [-]`: `-` keeps only tracks among the hashes read from stdin (`--not` inverts).
  - `mark [NAME] [-]` and `unmark [NAME] [-]`: `-` reads hashes from stdin. Without `-` they act on the playing track.
  - `queue next|append|remove <HASH|->`, `playlist get <NAME|->`, and `rekordbox export` takes `--playlist X` or `-` (exactly one, a usage error otherwise).
  - Commands that only took stdin now need `-` too, and are a usage error without it: `sort FIELD -a|-d -`, `view --hash|--artist|--title|--duration... -`, `queue replace -`, `export ... -`, `playlist new|append|replace NAME -`, `playlist contains [--all|--at-least N|--no] -`.
  - `mark`/`unmark` without `-` print "(playing track: Artist – Title)" on each line, so a forgotten `-` in a pipeline shows.
  - The `--yes` confirmations (`library dedup merge`, `library archive empty`) no longer read stdin when it is not a terminal: they exit 2 with "not a terminal: pass --yes to confirm".
  - `--no-stdin` is a hidden no-op, kept for old scripts.
  - Example: `mdma search --bpm 120..130 | mdma mark -`.
- **BREAKING: `mdma bookmark` and `mdma bookmarks` are now aliases of `mark` and `marked`.** The `--scope` option and the HASH argument are gone. Pipe hashes on stdin with `-` instead (`mdma … | mdma mark NAME -`), and pass the mark name as NAME.
- **BREAKING: `ListBookmarked` is removed** (it was never released). Use `ListMarked`. `WriteBookmark` stays as a deprecated alias of `WriteMark`.
  - Upgrade the node first: gateway and library (and console) together, then the CLI and TUI. A new gateway in front of an old library would time out, which is why those go together.
  - Older CLIs and TUIs keep working against the new node through `WriteBookmark`: their scopes are lowercased, a repeat writes nothing, and an invalid scope gets an error.
- **Old nodes.** A node that does not know a request now gives one error: "The node did not understand this request; it may be older than this CLI — upgrade the node." There is no fallback. The TUI shows the same text with "TUI" in place of "CLI". A new CLI against an old node shows this message.
- **Bookmark behaviour:**
  - `WriteBookmark` scopes are lowercased.
  - An empty, too-long or control/invisible scope is rejected with Internal.
  - Repeating a bookmark or mark writes nothing, and the original time is kept.
  - Retracted bookmarks no longer appear in listings.
  - Merge dedup compares bookmarks by mark, so "Banger" equals "banger".
- The now-playing error text is "Nothing playing".

- **BREAKING: mdma-cli now parses with hicli 0.2; clap is removed (ADR-015).**
  - Bad argument values are rejected while parsing, with exit code 2, before anything connects. Runtime failures (node unreachable, service error) exit 1.
  - The parser's error text replaces the old custom messages.
  - A bad `MDMA_NODE` is reported only when a node is needed. It exits 1 and names the variable.
  - `--node` (and `MDMA_NODE`) is `host[:port]`, port 1-65535; anything else is a usage error.
  - Track hashes on argv follow the stdin rule: at least 8 lowercase hex characters, optional `sha256:` prefix.
  - `search`: `--bpm` and `--year` reject bad values, `--key` and `--duration` now work, `--energy` must be 1-10.
  - Date options (`--added`, `--started`, `--stopped`) are date expressions. A value starting with a dash must be glued: `--added=-7`. `--added -7` as two words is rejected.
  - `mdma help <cmd>` is gone; use `mdma <cmd> --help`. `source NAME --help` shows the source group's page.
  - `--version` prints `Version: x.y.z`.
  - Completions come from the hidden `mdma generate-completions <bash|zsh|fish>`. elvish and PowerShell completions are dropped. Regenerate any installed completion scripts.

### Fixed

- **The library replies `InvalidRequest` to requests it cannot parse** (#97). Before, it sent no reply, and the stub's server died.
- `queue edit` and `playlist edit` use a unique temp file.

---

## [0.36.1] — 2026-11-04

### Fixed

- **The library no longer skips early facts at startup.** About 370 lines written by the first releases are now read.
  - `HasAlbumArt` stored as `true`/`false` is read as present/absent.
  - The early play events `Played` and `Skipped` are read as `TrackStopped` (completed or skipped).
  - This restores album-art flags and the earliest play history on existing libraries. The facts log is not rewritten, and new facts use the current format.

---

## [0.36.0] — 2026-11-04

### Added

- **Identity backfill.** `mdma library identity backfill [--pcm] [--no-wait]`, `status` and `cancel` compute AudioHash, and PcmHash on request, for existing tracks. It runs at low priority. AudioHash is now also computed at ingest.
- **PcmHash v1 (ADR-012).** A container-independent identity hash over decoded lossless samples (FLAC, WAV, AIFF). Compute it with `mdma library identity backfill --pcm`.
- **System logging.** Provisioned nodes now run socklog (`socklog-unix`) as the syslog daemon on `/dev/log`. Logs go under `/var/log/socklog/` (#89).
- **avahi-daemon is enabled on upgrade** (mdma-admin INSTALL), which fixes mDNS discovery on nodes where it was missing (#80).
- **Duplicate scan and merge (ADR-013).**
  - `mdma library dedup` lists duplicate groups: automatic, or needs confirmation with reasons.
  - `mdma library dedup --apply` merges the automatic groups.
  - `mdma library dedup merge <winner> <loser>... [-y]` merges a confirmed group.
  - Rules: latest fact wins per attribute, the newest copy is kept, ItemIds are unioned, and play history follows `Replaces`.
- **Self-healing at ingest.** A re-downloaded copy of the same purchase with the same audio merges automatically.
- **Archive.** Merged-away files go to `/music/archive/` and are never deleted directly.
  - `mdma library archive` lists them.
  - `mdma library archive empty [--yes]` is the only way to delete them permanently. It deletes only what was listed.
- **Deploy recipes.** `just deploy-<svc> [host]` takes an optional host; it defaults to prod (`PI_HOST`). Recipes use the project ssh config with BatchMode, so they never hang on a host-key prompt.

### Changed

- **Bandcamp hardening.** Sync defers, and resync and check refuse, when the library is unreachable, instead of re-downloading everything.
- **BREAKING: library IPC protocol.** Dedup and archive messages were added, and `blobs_removed` was renamed `blobs_archived`.
- **`mdma source` now takes the source name first: `mdma source <source-name> <command>`.** This applies to every per-source command: `sync`, `status`, `downloads`, `cancel`, `pause`, `resume`, `resync`, `check-item`, `check-updates`. For example, `mdma source sync bandcamp` is now `mdma source bandcamp sync`. `mdma source list` is unchanged, and `list` can't be used as a source name.
- **The `mdma bandcamp` command group moved under `mdma source`, with no deprecated alias.**
  - `mdma bandcamp playlists` is now `mdma source <name> playlists`.
  - `mdma bandcamp import-playlist <slug-or-url> [--name N] [--dry-run] [--no-wait]` is now `mdma source <name> import-playlist <slug-or-url> [--name N] [--dry-run] [--no-wait]`.
  - `mdma bandcamp import-status` is now `mdma source <name> import-status`.
  - A source without playlist support answers "source '<name>' does not support playlists" (or "... playlist import") and the command exits 1.

### Docs

- ADR-012 (PcmHash identity tier) is accepted. ADR-013 (duplicate merge rules) is added. ADR-014 (merge by fold) is proposed.

### Upgrade notes

The library IPC protocol changed. Library, gateway, console and CLI must be upgraded together: upgrade all mdma-* packages together, by name.

---

## [0.35.0] — 2026-11-03

### Added

- **`audio_hash` component (ADR-010, #55).** Computes an AudioHash: a tag-independent identity hash over container-defined byte ranges.
  - FLAC: audio frames.
  - MP3: frames, including Xing/LAME.
  - WAV: `fmt ` plus `data`.
  - MP4/M4A: `mdat`.
  - Trailing APEv2, Lyrics3v2, ID3v2-footer and ID3v1 tags are stripped, strongest signature first.
  - It never decodes and never panics on malformed input. Hashes are versioned as `audio-sha256-v1:<hex>`.
- **`AudioHash` newtype and fact.** A validated `AudioHash` newtype and a `MusicValue::AudioHash` fact variant.

### Not yet active

- Ingest does not compute or write AudioHash yet, and there is no backfill. Both come in a later release. No user-visible behaviour change.

### Docs

- ADR-010 is accepted, with the exact frozen v1 definition. It shipped in 0.34.0's tree; the code ships here.

### Known issues

- `mdma source sync` still times out client-side; the sync continues on the node (#81).
- The gateway serialises requests (#84).
- rekordbox import treats artist+title matches with different durations as matched (#85).
- Playback writes play events under short hashes (#86).
- Library projection follow-ups: retract scan cost, cover cache not refreshed while running (#87).

### Upgrade notes

`MusicValue` gained a variant. Per ADR-004, redeploy all services that embed the protocol together (gateway, library, console): upgrade all mdma-* packages together, by name.

---

## [0.34.0] — 2026-11-03

### Changed

- **Read-your-writes projection (ADR-011).** Every library write now reaches the in-memory index through one `catch_up` path: read stream, apply, advance cursor, under a lock.
  - The fact subscriber shares this path.
  - `WriteFact`, `RetractFact` and bookmarks now show up immediately.

### Fixed

- Facts applied twice after ingest. Duplicate memory cues and styles stayed in memory until restart and could leak into a rekordbox export taken in that window. Counter drift is fixed too.
- Back-to-back track replaces no longer lose `Replaces` ancestry (#44).
- **Ghost entries.** Replaced or retracted hashes no longer reappear as empty entries after replay. A track exists only while it has live facts.
- **Phantom rows.** Play-event-only entries written under short or empty hashes by older playback (#86) are no longer listed as tracks. On prod data the track count goes from 983 to 870.
  - Removing the empty-key phantom also makes playlist lazy repair work again. Before, every playlist line counted as live.
- **Deadlock.** Fixed a lock-order inversion in the ingest dedup path.
- **Multi-source facts.** Retracting one source's facts now keeps values that another source still asserts, instead of clearing them.

### Docs

- ADR-011 is new. ADR-004 is amended.

### Known issues

- `mdma source sync` still times out client-side; the sync continues on the node (#81).
- The gateway serialises requests (#84).
- rekordbox import treats artist+title matches with different durations as matched (#85).
- Playback writes play events under short hashes (#86).
- Library projection follow-ups: retract scan cost, cover cache not refreshed while running (#87).

### Upgrade notes

No protocol change. Only mdma-library behaviour changes, but upgrade all mdma-* packages together, by name.

Expect `tracks_indexed` / the library track count to drop by the number of phantom entries.

---

## [0.33.0] — 2026-11-03

### Added

- **Bandcamp playlist import runs on the node.** `mdma bandcamp import-playlist <slug-or-url>` now starts a background job in mdma-bandcamp.
  - It fetches the playlist and matches it against the library.
  - If owned tracks are missing, it runs a full collection sync and waits for the downloads.
  - It re-matches, then writes the playlist once. It never writes an empty playlist, and it replaces an existing one.
  - The CLI polls for progress.
  - New flag `--no-wait`, and new command `mdma bandcamp import-status`.
  - `--dry-run` reports matches and writes nothing.
  - Paused or timed-out downloads are reported in the result.
  - If an import is already running, a new one is refused ("Import NOT started", exit 1).

### Changed

- **Shared playlist import.** Playlist matching and writing moved into a shared `playlist_import` component. The rekordbox import uses it too.
- **rekordbox export path length.** New export paths are capped at 250 bytes of the encoded rekordbox Location, measured in NFD the way macOS stores names. rekordbox on macOS rejects paths of about 256 bytes and halts the whole import.
  - Long names are shortened title first, then album, then artist. Each gets a stable `~hash` suffix.
  - Paths already in the existing `rekordbox.xml` are kept, so rekordbox keeps their cues. `--replace` skips this grandfathering.
- **Source protocol.** `SourceRequest` and `SourceResponse` gained import variants.

### Fixed

- **Bandcamp sync.** Dedup no longer holds the download queue lock during library calls, so status polls don't stall.
- Items already queued or downloading are not queued twice, by sync, import or resync.
- Cancelling a queued item ends any wait on it.

### Internal

- CI frees runner disk space before building (#83).

### Known issues

- `mdma source sync` still times out client-side; the sync continues on the node (#81).
- The gateway serialises requests (#84).
- rekordbox import treats artist+title matches with different durations as matched (#85).
- Playback writes play events under short hashes (#86).

### Upgrade notes

mdma-gateway, mdma-bandcamp and the CLI must all be 0.33.0. The source protocol gained import variants.

Upgrade the mdma-* packages by name, never a bare `xbps-install -Su`, which would pull in the rpi-kernel on units that haven't run migrate-bootfs.

---

## [0.32.0] — 2026-11-02

### Added

- **Bandcamp playlist import.**
  - `mdma bandcamp playlists` lists your Bandcamp fan playlists, private ones included.
  - `mdma bandcamp import-playlist <slug-or-url> [--name N] [--dry-run]` imports a playlist into an MDMA playlist, in the same order.
  - Tracks are matched against the library by artist, title and duration.
  - A per-track report is printed: `✓` matched, `?` ambiguous or duration differs (not written), `✗` not in library.
  - It warns if fewer tracks were fetched than the playlist has.
  - It aborts without writing if a library lookup fails.
  - Re-running replaces the playlist, including manual edits.
  - The Bandcamp service fetches through the Pi's stored cookies. Only https bandcamp.com URLs are accepted.

### Changed

- **Source protocol.** New `ListPlaylists` and `GetPlaylist` requests and an `Unsupported` error.
- **mdma-bandcamp** answers unparseable requests with an error instead of stalling the gateway.
- **Shared playlist writing** for the rekordbox and Bandcamp imports. It only replaces on "already exists", and a lookup failure no longer silently drops tracks.

### Internal

- Fixed Rust 1.99 clippy lints across the workspace (#62). The workspace is clippy-clean with all targets.

### Known issues

- Long source operations block the gateway (#81).
- Avahi renames the node to `-2` when ethernet and wifi share a subnet (#80).
- Wifi association is delayed after boot (#79).
- Argon NEO 5 with wifi shows NVMe instability (#74, #69; see the research in #69).

### Upgrade notes

mdma-gateway, mdma-bandcamp and the CLI must all be 0.32.0. The gateway parses source messages, so older gateways reject the new requests.

The `mdma bandcamp` commands use a 30 s CLI timeout, but the gateway caps source requests at 10 s, and the gateway is blocked while a request runs. Don't run imports or syncs during playback (#81).

Units provisioned before 0.26.1 that haven't run migrate-bootfs: upgrade by naming the mdma-* packages explicitly, never a bare `xbps-install -Su`.

---

## [0.31.0] — 2026-11-02

### Added

- **Clean power-button shutdown (#77).** A short press on the Pi 5 power button now shuts the node down cleanly.
  - mdma-admin depends on acpid, and Void's stock handler runs `shutdown -P now`.
  - runit stops the services in order and a wtmp shutdown record is written.
  - There is no filesystem recovery on the next boot.
  - Verified on stage hardware. A long press is still a hard power cut by the PMIC; avoid it.
- **Persistent kernel log (#77).** The new `mdma-klog` service writes the kernel log to `/var/log/mdma-klog`, with svlogd rotation capped at about 20 MB.
  - The ring buffer is replayed once per boot, so the previous boot's kernel messages survive a reboot or power cut.
  - Caveat: after a hard cut, the last seconds before it may be missing, and an NVMe dropout cannot write its own errors to the NVMe.
- **Coverage.** New installs enable both during provisioning; existing nodes get them on the mdma-admin upgrade. The beacon SD also gets acpid.
- **Disabling.** To disable either service permanently: `touch /etc/sv/<svc>/down`. Upgrades re-link a removed `/var/service` link.

### Known issues

- Beacon self-update leaves the package half-configured (`uu`); run `xbps-reconfigure beacon` once afterwards (#76).
- mdma-playback logs a bare "Error:" after boot (#78).
- Prod halted after its ethernet was unplugged. Evidence points to a held power button (a hard PMIC cut), not software; the new mdma-klog will settle any recurrence (#74).
- The TUI and dj-workspace still use only `MDMA_NODE`.
- The beacon has no DNS fallback when the router's resolver does not answer, and the startup clock-sync wait is ineffective (#68).
- The update page may stay on "Update started" (#67).
- The wifi SSID is free text, so typos go unnoticed (#71).

---

## [0.30.0] — 2026-11-02

### Added

- **The CLI finds nodes on its own (#73).** `MDMA_NODE` is no longer required.
  - Nodes announce `_mdma._tcp` over mDNS. The gateway answers a new Identify request.
  - The CLI resolves its target in this order:
    1. `--node`, then `MDMA_NODE`
    2. local IPC on the Pi
    3. the remembered node, verified by Identify
    4. discovery, or an interactive pick
  - mDNS results are only candidates. Every address is confirmed by Identify before it is used or remembered, so a swapped Pi on the same IP is never silently targeted.
  - New commands: `mdma node list`, `select`, `forget` and `show`.
  - The remembered node is cached at `~/.config/mdma/node.json` on Linux, and under Application Support on macOS.
  - First use on macOS shows a Local Network permission prompt.

### Fixed

- **Packages are now assembled from `void-packages/srcpkgs` (#75).**
  - The 0.29.0 beacon package was missing the `beacon-wifi` service and its dependencies, so the wifi fallback from #72 could not start. 0.30.0 ships them.
  - The gateway now depends on avahi and ships a REMOVE script that withdraws its mDNS announcement on uninstall.
  - CI verifies every built package against its declaration.

### Known issues

- Prod halted after its ethernet was unplugged; under investigation (#74).
- The TUI and dj-workspace still use only `MDMA_NODE`.
- The beacon has no DNS fallback when the router's resolver does not answer, and the startup clock-sync wait is ineffective (#68).
- The update page may stay on "Update started" (#67).
- The wifi SSID is free text, so typos go unnoticed (#71).

### Upgrade notes

Beacon SD cards on 0.29.0 should self-update to get `beacon-wifi`.

Older gateways (0.29.0 and earlier) answer Identify as "unsupported". The CLI then treats them as unverifiable and won't remember them through discovery. Use `--node` until they are updated.

---

## [0.29.0] — 2026-11-02

### Added

- **The beacon reuses the installed system's wifi when there is no ethernet (#72).** Service mode, recovery and reinstall now work on wifi-only units without a cable.
  - It mounts the root partition read-only, never touches `/music`, and never touches the NVMe at all when ethernet is linked.
  - It copies the wifi config verbatim into tmpfs, so a 5 GHz `freq_list` pin survives. Credentials never land on the SD card.
  - The UI shows the network source and warns about provisioning over wifi (#69).

### Changed

- **Reinstall, Wipe all, and Preserve with a reformatted root keep the current wifi settings** when the wifi fields are left blank on a beacon running on the installed system's wifi. To provision without wifi, boot the beacon with ethernet attached.
- **The beacon package now depends on wpa_supplicant, dhcpcd, iw and wireless-regdb**, and ships a `beacon-wifi` service (log in `/var/log/beacon-wifi`).

### Known issues

- The beacon has no DNS fallback when the router's resolver does not answer, and the startup clock-sync wait is ineffective (#68).
- The update page may stay on "Update started" (#67).
- The wifi SSID is free text, so typos go unnoticed (#71).

### Upgrade notes

Existing beacon SD cards: self-update installs the new dependencies and enables `beacon-wifi`.

Older images may lack the Pi 5 wifi firmware, which comes from `rpi-firmware`. If `/usr/lib/firmware/brcm/brcmfmac43455-sdio.raspberrypi,5-model-b.bin` is missing, install `rpi-firmware`, or flash a new image. New images include it.

---

## [0.28.2] — 2026-11-02

### Fixed

- **mdma-bandcamp no longer crash-loops when `/etc/mdma/bandcamp-cookies.json` is missing or invalid (#70).** Previously it exited and runit restarted it every second, producing two log lines a second and constant NVMe writes on any node without a Bandcamp login. It now stays up in a "not configured" state and reports "Bandcamp not configured: upload cookies via the web console". It picks up cookies after the console upload, which restarts the service. The stale `mdma-909.local` hint is gone from the error.

### Correction

- **0.28.1 presented PCIe Gen1 as the fix for the NVMe dropout (#69). Further testing shows it only delayed it.** On a Pi 5 in an Argon NEO 5 M.2 case with 2.4 GHz wifi active, Gen1 (`dtparam=pciex1_gen=1`) postponed the dropout from about 1 minute to about 25 minutes. With the wifi limited to 5 GHz (`freq_list` in `wpa_supplicant.conf`), the unit has stayed stable for over an hour so far. The Gen1 setting stays. On affected hardware, prefer 5 GHz wifi or ethernet. Investigation continues in #69.

### Known issues

- The beacon has no DNS fallback when the router's resolver does not answer, and the startup clock-sync wait is ineffective (#68).
- The update page may stay on "Update started" (#67).
- The wifi SSID is free text, so typos go unnoticed (#71).

---

## [0.28.1] — 2026-11-01

### Fixed

- **NVMe dropout on Pi 5 with wifi active (#69): root cause found.** In an Argon NEO 5 M.2 case the NVMe dropped off PCIe within a minute of boot whenever the Pi's wifi radio was active (2.4 GHz transmissions interfering with the PCIe Gen2 link on the case's ribbon). Ruled out: power supply, kernel version (6.12.87 vs 6.12.95), `/boot` consistency, and the NVMe APST/ASPM kernel params added in 0.28.0. Provisioning now always writes `dtparam=pciex1_gen=1` into the NVMe boot partition's `config.txt` (PCIe Gen1, about 250 MB/s, ample for audio). The write is section-aware (applies at top level / `[all]`) and idempotent. The 0.28.0 cmdline params stay as a defensive measure.
- **`cmdline.txt` and `config.txt` are now written atomically** (temp file + fsync + rename). Previously `cmdline.txt` was rewritten in place, and a power loss could leave it empty (unbootable).
- **A missing `config.txt` on the target boot partition is now a provisioning error** instead of being silently created.

### Correction

- 0.28.0 said the NVMe dropout was fixed by disabling APST/ASPM. That was incomplete: those params did not prevent it; PCIe Gen1 does.

### Known issues

- The beacon has no DNS fallback when the router's resolver does not answer, and the startup clock-sync wait is ineffective (#68).
- mdma-bandcamp crash-loops when no cookie file exists (#70).
- The update page may stay on "Update started" (#67).
- The wifi SSID is free text, so typos go unnoticed (#71).

### Upgrade notes

Already-provisioned nodes do not get the setting automatically. To apply it by hand, append `dtparam=pciex1_gen=1` under an `[all]` section at the end of `/boot/config.txt` and reboot. Verify with `cat /sys/bus/pci/devices/0001:01:00.0/current_link_speed`, which should print `2.5 GT/s PCIe`. Alternatively, reprovision with "Keep existing system and data".

`config.txt` is an rpi-firmware conf_file: package updates keep your edit and write new defaults to `config.txt.new-*`.

Hardware note: metal cases with the NVMe on a ribbon near the wifi antenna (e.g. Argon NEO 5) are susceptible. Ethernet-only units were not affected.

---

## [0.28.0] — 2026-10-29

### Fixed

- **NVMe dropout on Pi 5 (#69).** With kernel 6.12.95 the NVMe controller dropped off PCIe about 65 seconds after boot (`controller is down; will reset: CSTS=0xffffffff`), hanging all disk I/O and SSH. Power was ruled out. Provisioning now writes `nvme_core.default_ps_max_latency_us=0 pcie_aspm=off pcie_port_pm=off` into the boot partition's `cmdline.txt`. The write is idempotent: reprovisioning with Preserve does not duplicate the parameters, and conflicting values are replaced.

### Changed

- **Beacon provisioning form: one exclusive choice for existing data.** "Reinstall OS" and "Wipe drive" were independent checkboxes, and wipe silently won when both were ticked. They are now a single radio group (keep existing system and data / reinstall OS / wipe drive), posted as one `existing_data` field. Wipe still requires the typed confirmation word and the drive fingerprint. A page reload never restores a hidden wipe selection.

### Known issues

- The beacon has no DNS fallback when the router's resolver does not answer (#68).
- mdma-bandcamp crash-loops when no cookie file exists (#70).
- The update page may stay on "Update started" (#67).

### Upgrade notes

Already-provisioned nodes do not get the NVMe parameters automatically, because only provisioning writes `cmdline.txt`. To apply them by hand, append ` nvme_core.default_ps_max_latency_us=0 pcie_aspm=off pcie_port_pm=off` to the single line in `/boot/cmdline.txt` and reboot. Alternatively, reprovision with "Keep existing system and data".

Update the beacon through its UI ("Update") to get the new form and the NVMe fix.

---

## [0.27.1] — 2026-10-26

### Fixed

- **Beacon self-update never worked: wrong dependency.** The beacon package depended on `avahi-daemon`, which is not a Void package. The package is `avahi`; `avahi-daemon` is only its service name. Every beacon update since 0.22.1 failed with `MISSING: avahi-daemon>=0`.
- **Beacon self-update could not find the MDMA package repo (#66).** SD images never configured the MDMA repository, so `xbps-install -u beacon` reported "Package 'beacon' not found". The beacon package now ships `/etc/xbps.d/10-mdma.conf` as a conf_file. The image build now refuses to produce an image without it, including when a stale cached platformfs is present.
- **The update check reported "Already at latest version" when it had actually failed.** Failures are now reported with xbps's message. When the beacon is already up to date, the install step is skipped.

### Correction

- The 0.22.1 entry "beacon depends on `avahi-daemon` — was `avahi`" was wrong; `avahi` was the correct package name. The old line is left as it is.

### Known issues

- The update page may stay on "Update started" when there is nothing to update, or when the update fails (#67).

### Upgrade notes

Beacons from an image built before 0.27.1 have no MDMA repo configured, so they cannot self-update to 0.27.1 until you do this once, as root on the beacon (`ssh root@welcome-to-mdma.local`, password `voidlinux`):

```
echo 'repository=https://johlrogge.github.io/modular-digital-music-array/aarch64' > /etc/xbps.d/10-mdma.conf
xbps-install -S
xbps-install -u beacon
```

After that, the update button in the beacon UI works.

No `avahi-daemon` workaround is needed when upgrading straight to 0.27.1, because xbps checks the new package's dependencies, which are correct. Alternatively, flash a fresh 0.27.1 beacon image.

---

## [0.27.0] — 2026-10-26

### Added

- **Optional wifi in the beacon provisioning form** (#41) — three fields: SSID, passphrase, and a required country code.
  - The provisioned Pi prefers ethernet whenever it is plugged in and falls back to wifi otherwise. This comes from dhcpcd route metrics, with no custom fallback logic.
  - wpa_supplicant runs from the stock runit service, pinned to wlan0.
  - The passphrase never reaches the Pi: the beacon derives the WPA PSK (PBKDF2) and writes only that, to a 0600 file.
  - The passphrase is redacted from all logs, including the beacon's `/logs` page. It is never echoed back into a page; the wipe-override form asks for it again.
  - The plan summary says whether existing wifi is kept: kept when existing data is preserved; removed when the OS is reinstalled or wiped, or the root partition is reformatted.
  - Recovery: if wifi fails, plug in ethernet and reprovision.
  - See ADR-008.
- **New `private-file` component** — writes credential files atomically: a unique temp file, then fsync and rename, with the exact mode applied. A symlink at the target is replaced, not followed. mdma-console's cookie file now uses it.
- **New `wifi-config` component** — validated SSID, passphrase and country types, plus PSK derivation and wpa_supplicant config rendering.

### Known limitations

- WPA3-only (SAE) networks are not supported; WPA2 and WPA2/WPA3 mixed mode work.
- Only one network can be configured.
- Changing wifi on an already-provisioned Pi requires reprovisioning.
- `<host>.local` may resolve to two addresses while both ethernet and wifi are up.

### Upgrade notes

Wifi is set only at provisioning time, so existing installs are not affected. Leaving the wifi fields blank behaves exactly like 0.26.1. The 0.26.1 migration notes (`migrate-bootfs`) still apply to Pis provisioned before 0.26.1.

---

## [0.26.1] — 2026-10-26

### Fixed

- **NVMe boot partition is now mounted at `/boot`** (#65) — kernel updates via xbps reached the rootfs `/boot` but not the boot partition the firmware reads, so a Pi hung on its next reboot after `xbps-install -Su`.
- **Provisioning never destroys data by accident** (ADR-007):
  - an existing partition table is never rewritten;
  - failed partition reads abort instead of being treated as empty;
  - data partitions are formatted only when created in that run;
  - fstab uses PARTUUID, with `nofail` on data partitions;
  - the beacon no longer updates itself mid-provision.
- `/etc/mdma` is writable by the `mdma` group, and the Bandcamp cookie file is mode 0600 (#38).
- The SD image's `config.txt` no longer accumulates duplicate initramfs lines (#64).

### Added

- **Reboot guard** — `mdma admin boot-health` checks that the boot partition holds the installed kernel, and `mdma-admin` refuses to reboot into a kernel without matching modules (`--force` overrides).
- **`/usr/libexec/mdma/migrate-bootfs`** for already-provisioned units: dry-run by default, `--apply` to change anything, resumable, never touches `/music`.
- **Beacon "Boot order" page** (#63) — switch between SD-first (rescue) and NVMe-first (normal).
- ADR-006 (boot partition at `/boot`) and ADR-007 (provisioning never destroys data partitions); ADR-002 amended.

### Changed

- Force-wipe is replaced by **Reinstall OS** (boot/root/var only) and a deliberate **Wipe drive**, which requires typing `WIPE` and checks that the drives have not changed since the page loaded.

### Upgrade notes

Do not run `xbps-install -Su` on units provisioned before 0.26.1 until `migrate-bootfs` has run. Install the new `mdma-admin` first (`xbps-install -u mdma-admin`), then run `/usr/libexec/mdma/migrate-bootfs` (review the dry-run, then `--apply`).

---

## [0.26.0] — 2026-10-24

### Added

- **Gapless playback** — the next queued track is preloaded and the mixer switches to it sample-accurately when the current track ends (verified on hardware: 0-sample gap/overlap at the join). A sample-rate change between tracks (e.g. 44.1 to 48 kHz) falls back to playing the current track out fully and reopening the output (~90 ms gap, no cut tail).
- **Encoder delay/padding trimming** for lossy formats (MP3/AAC) so joins are gapless there too.
- **Skip reuses the preloaded track** (~10 ms to start).
- **Immediate pause/resume** (resumes at the exact sample); volume is applied at the output so changes are heard immediately. Engine side only; CLI/playback control for volume and seek is not yet exposed (see #60).
- **Stream source protocol** — `Preload`/`ClearPreload` commands and `preloaded` (the track that plays next) in the status.

### Changed

- Now-playing and position follow what is actually heard (previously ran ~4 s ahead).
- Logging: status polls and per-track lifecycle messages are at debug level; info logs contain only meaningful events (track advances, loads, errors). Underrun warnings only for real mid-stream starvation.
- Removed the unused `admin-ipc-client` component; builds go through polylith profiles only.

### Fixed

- PipeWire output data race between the RT callback and the control thread (#58) — could crash on skip/stop.
- Old-track audio could leak into the next track on skip.
- `mdma-audio` and `mdma-playback` no longer exit on unknown/unparseable commands.

### Upgrade note

Deploy `mdma-audio` before `mdma-playback`: a new `mdma-playback` sends `Preload`, which 0.25.x `mdma-audio` cannot parse. Package upgrades via `xbps-install -Su` handle both together.

---

## [0.25.2] — 2026-10-24

### Fixed

- **Auto-advance no longer cuts the last ~4–5 s of every track** — a track now counts as finished only after its ring buffer is empty and the PipeWire output has played everything out (two consecutive silent callbacks). Underrun warnings no longer spam the log while idle, and the audio callback no longer allocates per call.

### Added

- **`mdma-playback` logs each automatic track advance** — finished track, next track, and position/duration.

### Changed

- devenv-generated `.claude` paths are no longer tracked; `Cargo.lock` catch-up.

### Known limitations

- Very short tracks (under ~4.5 s) can still be cut in a rare timing window.
- Gapless playback is planned next.

---

## [0.24.0] — 2026-06-19

### Changed

- **`mdma library track replace` is now a HARD replace** — the new file is ingested, the old track's facts are fully retracted (the old hash stops resolving entirely, not just hidden), a `Replaces` provenance link is recorded on the new track, and playlists rewire to the new track. Self-healing replacement chains are followed on read, including multi-step chains.
- **Track lifecycle commands moved under `mdma library track`** — `replace`, `delete`, `restore`, and `orphans` are now subcommands of `mdma library track` (previously top-level `mdma track`).

### Fixed

- **Fact retraction now matches on value AND source** — a metadata correction or single-source retraction no longer clobbers a still-valid value asserted by a different source. Closes #96, closes #2.

---

## [0.23.0] — 2026-06-12

### Added

- **Track lifecycle commands** — manage track identity over time without rewriting history.
  - `mdma track replace <old-hash> <new-file>` — ingest a better-quality version of a track; the old track is marked `SupersededBy` and every playlist referencing it is rewritten in place with position preserved. The file path must be on the device running the library service.
  - `mdma track delete <hash>` — soft-delete: track is hidden from search, lists, and exports; the file remains on disk and is fully recoverable.
  - `mdma track restore <hash>` — un-hide a soft-deleted or superseded track.
  - `mdma track orphans` — list hidden tracks (deleted or superseded) as garbage-collection candidates.
  - Design: pure-assert facts (`SupersededBy`, `Deleted`) per ADR-003; content hash remains the library's identity key. Closes #25.
- **CDJ-safe AIFF/WAV export** — `mdma rekordbox export` now downsamples sources above 48 kHz (96→48 and 88.2→44.1 using musical-ratio halving via the soxr resampler) so Pioneer CDJs no longer reject exported files as an illegal format. Sources at ≤48 kHz pass through untouched. Every resample is logged. Closes #28.

### Fixed

- **CI stability** — switched to stable nixpkgs (nixos-25.11) and a slim CI shell, eliminating the recurring Nix cache-eviction failures (CVE-2025-5244).

---

## [0.22.1] — 2026-06-10

### Fixed

- **Package build pipeline silently dropped `depends=` from void-packages templates** — `xbps-create` was invoked without `--deps`, so runtime dependencies declared in void-packages `template` files were never embedded in the built `.xbps` packages. mdma-console, mdma-audio, mdma-playback, and beacon now declare correct runtime dependencies in the built packages. Affected all releases since v0.3.0.
- **Rekordbox AIFF export no longer fails on fresh installs** — ffmpeg is now pulled automatically as a transitive dependency of mdma-console; manual `xbps-install -y ffmpeg` is no longer required after provisioning.
- **mdma-playback correctly depends on mdma-audio** — the dependency was declared in the void-packages template but was silently dropped by the build pipeline; it is now embedded in the built package.
- **beacon depends on `avahi-daemon`** — was `avahi`, which is a different package name and broke transitive dependency resolution.

---

## [0.22.0] — 2026-06-10

### Added

- **Service mode** — boot-to-beacon recovery path accessible from the web console (`/admin`) and CLI (`mdma admin service-mode status|enable|disable`). Flips EEPROM `BOOT_ORDER` to SD-first so the next reboot lands on the beacon SD card; beacon auto-reverts to NVMe-first after provisioning completes. Closes #37.
- **`mdma-admin` service** — new root-owned service that owns system-level operations (EEPROM writes, reboot). Exposed at `/run/mdma/admin.sock` (`0660 root:mdma`) so only the gateway can dispatch privileged operations.
- **`mdma admin reboot`** — graceful system reboot via CLI.
- **Web console `/admin` page** — status, enable, disable, and reboot buttons; destructive actions are confirm-gated.

### Changed

- **EEPROM helpers extracted to shared `rpi_eeprom` component** — consumed by both `mdma-beacon` stage5 and `mdma-admin`. No user-visible change.

### Security

- **Admin IPC socket restricted to `root:mdma` (`0660`)** — the `/run/mdma/admin.sock` socket is only accessible to `root` and the `mdma` group, preventing unprivileged processes from issuing EEPROM or reboot commands.

---

## [0.21.0] — 2026-06-10

### Added

- **"Force Wipe and Re-provision" button on the beacon main form** — always-visible destructive reprovision option with a hostname-typing confirmation gate. Previously the option only appeared in an error panel when a partition layout incompatibility was detected.
- **Nonfree repo support for Pi firmware tools** — Void Linux's nonfree repository is now added to both image build and provisioning so `rpi-eeprom` is available on the provisioned Pi.
- **Clock-sync wait before beacon HTTP serve** — the beacon waits for chrony to synchronise the system clock before accepting connections, avoiding TLS certificate verification failures on a fresh boot.

### Fixed

- **Pi 5 wouldn't boot from NVMe — GPT partition type GUID** — Pi 5 firmware refused to treat a "Linux filesystem" GPT partition type as an NVMe boot candidate even when its content was FAT32. The boot partition now receives the Microsoft Basic Data GUID.
- **Pi 5 wouldn't boot from NVMe — missing `PCIE_PROBE=1`** — without this flag written to EEPROM alongside `BOOT_ORDER=0xf164`, the bootloader does not probe PCIe at all, making the NVMe slot in `BOOT_ORDER` a no-op. Fresh Pis now get this written explicitly during provisioning.

### Changed

- **Beacon SD image size bumped to 2GiB** — required to fit the rpi-eeprom toolchain.

---

## [0.20.2] — 2026-05-30

### Fixed

- **`mdma source sync bandcamp` — duplicate re-downloads when Bandcamp lists multiple purchase entries for the same album** — if you bought an album more than once (e.g. vinyl and digital), MDMA would re-download it on every sync. A pre-download identity probe now checks for an exact normalized artist + album match among tracks already in the library; when a match is found the new item ID is backfilled so future syncs short-circuit via the cheaper ID path.
- **Bandcamp tracks with filenames containing adjacent dots silently dropped** — tracks whose title ends in a period (e.g. `Paramnésie I..flac`, where the period is part of the title before the extension) were rejected by an overly broad `..` substring guard. The check now rejects only genuine `..` path components. Dropped files now emit a warning instead of disappearing without a trace.

---

## [0.20.1] — 2026-05-12

### Fixed

- **`mdma rekordbox export` — missing playlist tracks and duplicate collection entries** — tracks would appear in `<COLLECTION>` but be absent from one or more `<PLAYLIST>` entries in the exported `rekordbox.xml`. On repeated export runs, duplicate `<COLLECTION>` entries for the same source track accumulated because the existing-XML matcher failed to recognise tracks it had already written. Root cause: `file://` URIs produced by two different code paths differed in case, and the URI comparison was case-sensitive. URIs are now normalised to lowercase at every lookup boundary before comparison.

---

## [0.20.0] — 2026-05-09

### CLI — Rekordbox XML export (`mdma rekordbox export`)

Exports the library (or a piped set of track IDs) as a `rekordbox.xml` file that Rekordbox can import directly. Tracks are transcoded to AIFF and laid out under an artist/album directory tree. Playlist structure is preserved. Subsequent export runs update the XML in-place — tracks already present in the file are not re-transcoded.

---

## [0.18.0] — 2026-05-04

### CLI — Manual fact editing (`mdma fact add` / `mdma fact retract`)

Users can now add or retract individual metadata facts on tracks directly from the CLI, without going through a re-import or rekordbox sync.

```
# Add a corrected BPM:
mdma fact add sha256:abc123 --field bpm --value 128.5

# Add a key in Camelot or traditional notation:
mdma fact add sha256:abc123 --field key --value 8B
mdma fact add sha256:abc123 --field key --value "C Major"

# Retract an incorrect genre tag:
mdma fact retract sha256:abc123 --field main-genre --value "Electronic"
```

Supported fields: `title`, `artist`, `album`, `album-artist`, `track-number`, `disc-number`, `year`, `bpm`, `key`, `main-genre`, `style-descriptor`, `full-genre`, `isrc`, `label`, `recording-year`, `recording-date` (YYYY-MM-DD), `comment`, `beatport-track-url`, `beatport-label-url`, `bandcamp-url`.

Facts are written with `FactOrigin::User` attribution, identical to bookmarks. Partial hashes are accepted (git-style prefix matching). Tab-completion on `--field` is supported via shell completion scripts.

**Note:** `mdma fact retract` writes a value-specific Retract record to ACID, but the library's in-memory materialization currently clears the scalar field regardless of the retracted value. If you retract a value that doesn't match the currently-displayed value, the field will briefly appear cleared in memory until the next library restart re-derives it from the fact stream. (Tracked as a follow-up.)

---

## [0.17.0] — 2026-05-01

### Breaking Changes

**`AcidEvent::FactsWritten` removed.** The single event variant is replaced by two distinct variants — `FactsAsserted` and `FactsRetracted` — so subscribers can react to assertions and retractions independently. The corresponding pub/sub topics split from a single topic to `acid/facts/asserted` and `acid/facts/retracted`. External consumers must subscribe to the `acid/` prefix and match both new variants.

### Fixed

- **ACID cursor drift after retractions** — the ACID cursor (and `line_count`) was only advanced on `WriteOk`, never on `RetractOk`, so cursors drifted after every retraction batch. The cursor now advances correctly on both `WriteOk` and `RetractOk`.

---

## [0.16.7] — 2026-05-01

### Console — M4A upload picker fix

The upload dialog's file input `accept=` list and help text now include `.m4a`. The 0.16.6 release added server-side M4A ingest support, but the HTML file picker was still restricted to `.flac/.mp3/.wav/.aif/.aiff/.zip`, which caused phones and most desktop browsers to hide M4A files in the chooser even though the server would have accepted them. The `.aif` and `.aiff` entries have also been removed from the picker — AIFF is export-only and listing it was misleading.

---

## [0.16.6] — 2026-05-01

### Library — M4A ingestion

M4A files (MPEG-4 audio container carrying AAC or ALAC) are now ingestible alongside FLAC, MP3, and WAV. The filename-derived metadata fallback introduced in 0.16.5 applies to M4A as well — when no embedded title or artist tags are present, both are derived from the filename stem using a `" - "` split. AIFF remains export-only. DRM-protected M4A files (Apple FairPlay) are not decoded; they surface as decode errors rather than silently producing empty tracks.

---

## [0.16.5] — 2026-05-01

### Library — WAV ingestion with filename-derived metadata fallback

WAV files are now ingestible. When no embedded title or artist tags are present, the library derives them from the filename stem using a `" - "` split (preserving titles that contain dashes). AIFF remains export-only. Because stainless-facts use replace semantics, a later manual edit naturally overrides any filename-derived fact.

---

## [0.16.4] — 2026-05-01

### Runit chown audit — all remaining services fixed (#85)

A systematic audit of all runit run scripts found the same root-owned-directory pattern that drove the 0.16.1–0.16.3 hotfixes in three more services; all three are fixed in one sweep.

- `mdma-acid`: `/metadata` and `/run/mdma` added to `chown mdma:mdma` — ACID writes `facts.jsonl` to `/metadata` but the directory was never chowned, so a fresh provision would fail on first write.
- `mdma-bandcamp`: `/run/mdma/sources` and `/var/lib/mdma` added to `chown mdma:mdma` — socket directory and cache location were `mkdir`'d but left owned by root.
- `mdma-library`: `/metadata` added to the existing `chown` line — the directory was created by `mkdir -p` but ownership was never set, leaving ACID-routed writes broken on a fresh install.

All three are latent bugs currently masked by directories being mode 0755 on existing provisioned systems.

---

## [0.16.3] — 2026-05-01

### Library

The 0.16.2 hotfix added `/music/cover-art` to the `chown mdma:mdma` line in the runit run script but omitted it from the preceding `mkdir -p`. The directory was never created, so the `chown` silently no-op'd and the library still could not write cover-art files in a root-owned `/music`. Fix: `/music/cover-art` added to the `mkdir -p` call so the directory is created before ownership is set.

---

## [0.16.2] — 2026-05-01

### Library

Cover-art directory creation failed with `Permission denied` after any `mdma-library` service restart — the same root-ownership issue that affected `/music/inbox` in 0.16.1. The runit run script created `/music/cover-art` before `chpst` dropped privileges, leaving the directory owned by `root:root` and unwritable for the `mdma` user. Fix: `/music/cover-art` added to the existing `chown mdma:mdma` line alongside `/music/inbox`, `/music/blobs`, and `/run/mdma`.

---

## [0.16.1] — 2026-05-01

### Library

Bandcamp track extraction failed with `Permission denied` after any `mdma-library` service restart. The runit run script created `/music/inbox` and `/music/blobs` during startup but left them owned by `root:root 755`. Because bandcamp runs as the `mdma` user, it could not write extracted tracks to those directories until the service happened to be started as the correct user. Fix: the run script now calls `chown mdma:mdma` on `/music/inbox`, `/music/blobs`, and `/run/mdma` immediately after the `mkdir` calls, before `chpst` drops privileges.

---

## [0.16.0] — 2026-04-27

### Library — ACID is now sole reader and writer for all facts (#71)

- All library fact reads and writes now go through ACID over IPC. The six direct `facts.jsonl` read sites and two direct write sites in `service.rs` are gone.
- New ACID protocol operations: `RetractFacts` request, `ReadEntity` request, `RetractOk` response, `EntityFacts` response.
- Library refactored at all call sites to use the new protocol operations — no more direct file access from the library service.
- `IndexedTrackInfo` gained an `item_id` field for round-trip entity identity.
- New `event_cursor` for incremental `TrackStarted`/`TrackStopped` reads — services can ask for facts since a known position without re-reading the full stream.
- ADR-001 (`docs/adr/001-acid-sole-writer-of-facts-jsonl.md`) promoted to **Accepted**. The north star is locked.

### Packaging

- INSTALL scripts for all 8 services now create `/var/log/<svc>` at install time. Previously `mdma-audio` and `mdma-acid` were missing this step, causing log directory errors on first install.

### Polylith

- `dirs` and `socket2` added to `Polylith.toml`. Profile drift fix: `cargo polylith change-profile` no longer drops these dependencies.

---

## [0.15.5] — 2026-04-27

### Library

- Bootstrap reads every fact from ACID on startup — no file fallback. If ACID is unreachable or returns nothing, the service fails loudly instead of silently falling back to `facts.jsonl`.
- Removed the cursor-on-disk dance: the library no longer persists a restart cursor to disk and no longer asks ACID for facts after a stale cursor.
- ACID fails loudly on errors — no silent partial state on startup.

### ACID

- Logs its backend (`fact_store_memory` or `fact_store_file`) at startup so the active profile is visible in the service log.

---

## [0.15.4] — 2026-04-27

### ACID

- `replay_from_file` added to the in-memory ACID backend — enables seeding the in-memory store from an existing `facts.jsonl` for development and testing.

### CI

- Production profile wired into the CI build pipeline.

---

## [0.15.3] — 2026-04-27

### Beacon / Provisioning

- Stage 3 false-skip after `wipefs` fixed — partition detection now uses `blkid` instead of `lsblk` (#53).
- SD and NVMe `cmdline.txt` both now reference the NVMe partition by PARTUUID (#54, #55).
- `/music` subdirectories created and chowned during provisioning (#60).
- `bandcamp.conf` seeded from `.example` on first boot (#61).
- `authorized_keys` written with 0600 permissions — was silently rejected by OpenSSH at 0664 (#62).

### Logging

- Services write logs to disk via `svlogd`. Beacon UI tails the on-disk log rather than the process stream. New `/logs` page lists rotated log files.

---

## [0.14.0] — 2026-04-21

### Console

- Queue playlists directly from the web console.
- Reorder queue entries with ↑/↓ buttons.

### CLI

- `--not` with stdin excludes: pipe track IDs to exclude from search results.
- `--played never` filter: list tracks that have never been played.
- Sort by `start` and `stop` (last started / last stopped timestamps).

### Library

- `TrackInfo` now exposes `last_started` and `last_stopped` fields.

---

## [0.13.0] — 2026-04-19

### TUI — Search and filters

- Field-aware search grammar in SearchPane: `:artist 'bonobo'`, `:bpm 120`, `:title 'foo bar'`, `:added -7`, etc. Bare words search any_text (title/artist/album/label/genre).
- Live search — results update on every keystroke.
- `s` and `/` filter the current list live (pane display-string match).
- `,` clears selection.
- Genre counts show real track numbers.
- `:history [days]` opens a SearchPane preset with `:started '-N..~'`. Default 7 days.
- CLI: `mdma search --added -7` now accepts hyphen-prefixed date expressions.

### TUI — Multi-pane tabs (nnn-style)

- 5 tab slots per side. Keys `1`–`5` = left side; `6`–`9`, `0` = right side.
- Pressing a key for an empty slot clones the currently-focused pane into it.
- No explicit close — tabs overwrite by navigation or by being cloned into.
- Tab bar with LRU-priority shrinking of inactive titles.

### TUI — DJ-workflow shortcuts

- `A` adds currently-playing track to focused playlist or queue.
- `P` plays selected track(s) immediately (queue_next + skip, queue preserved).
- Playlist cut/paste: `x`/`X` to select; `d` cuts to clipboard; navigate; `p` pastes after cursor.
- `Shift+J`/`Shift+K` moves the entire selected block up/down (Kakoune/Helix semantics; non-contiguous gracefully declined).
- `u` undoes the last mutation on the active pane (playlist-only in v1).

### TUI — UX fixes

- Panes with text input capture all keys until `Esc` — no more `a`/`s`/`P` hijacking during search typing.
- Palette no longer eats `h`/`l` in `:help` etc.
- Album drill-down default sort: disc asc, track asc.
- Inbox scanner ignores macOS AppleDouble sidecar files (`._*`).

### Playback engine

- MP3 decoder no longer strips zero-padding from decoded segments — fixes scratchy/roboty MP3 playback.
- Decoder moved from tokio task to `std::thread` to avoid IPC contention.
- Mixer no longer busy-spins on a full output ring.
- Mixer no longer silence-pads when the track buffer briefly underruns.
- Output uses the source's native sample rate — 44.1 kHz MP3 no longer resampled to 192 kHz unnecessarily.
- Flush on track change — skip latency ~50 ms instead of seconds.
- `allowed-rates` PipeWire config added so the graph can switch rate natively.

### Library

- `mdma-library` creates `playlists/` subdirectory on startup and before each write — fresh installs can reorder playlists on first try.
- Retract-aware fact fold.

### Bandcamp

- `mdma source check-item <source> <id>` — on-demand stale check via track-count comparison.
- `mdma source check-updates <source> [--apply]` — batch stale detection across the collection.
- `mdma source resync <source> <id>` — force-resync for manual override.

---

## [0.11.0]

- **Polylith workspace migration** — root `Cargo.toml` is now a stub. All builds go through `cargo polylith cargo --profile <profile> <cmd>`.
- **Bookmarks** — `mdma bookmark [<hash>] [--scope <set-name>]` and `mdma bookmarks`. Stored as `Bookmarked` facts with `FactOrigin::User`.
- **TUI bookmark keybinding** — `b` in Playback mode bookmarks the currently playing track.
- **`FactOrigin::User`** — new variant for user-initiated facts.

## [0.9.0]

- **mdma-tui** — intelligent column compression in track lists. BPM and key columns dropped first when space is tight, then duration, then artist.

## [0.8.1]

- **playback_engine** — removed multi-deck abstraction; single `Option<Track>` model. `SeqCst` atomics replaced with `Acquire`/`Release` pairs for aarch64 correctness.
- **mdma-audio** — updated to match simplified `PlaybackEngine` API.

## [0.8.0]

- **mdma-tui** — dual-pane terminal UI (browser/queue). Modal keybindings: Normal and Playback modes. Command palette (`:`) for play/pause/stop/next/clear/shuffle/quit. `q`/`Q` queue append/next. `?` help overlay. Live queue sync via event bus.
- **mdma-playback** — `Play`/`PlayQueue` resumes a paused track instead of popping the queue.
- **nng-transport** — 5-second send/receive timeouts on all client sockets.

## [0.7.0]

- **mdma-audio** — new service wrapping PlaybackEngine, speaks `stream_source_protocol` over NNG.
- **mdma-playback** — pure queue manager; drives sources via `StreamClient`. Queue entries carry `source: String`.
- **stream_source_protocol** — new component: `StreamCommand`/`StreamResponse`/`StreamTrackInfo`/`StreamPlaybackState`.

## [0.6.2]

- **Date expression fix** — single-component expressions (e.g. `15`) interpreted as day, not year.
- **CLI `--added` help text** — corrected to describe positional component order.

## [0.6.1]

- **Package build fix** — `version.workspace = true` handled correctly in package scripts.

## [0.6.0]

- **Album Order** — CLI and console album views sort by DiscNumber then TrackNumber.
- **AddedAt Tracking** — every track records when it was added; queryable via `--added`.
- **Album Art Cache** — album-level cover art fallback.
- **Date Expressions** — new `date_expression` crate with relative date syntax (`~`, `^`, `$`, `+/-N`, `/`-separated).
- **CI** — git-hooks input added to devenv.yaml.
