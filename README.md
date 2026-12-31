# MDMA — Modular Distributed Music Architecture

A hi-fi music player for Raspberry Pi 5. Indexes your FLAC and MP3 library, streams to a USB DAC at 192 kHz via PipeWire, and is fully controlled from the command line — composable with dmenu for keyboard-driven browsing and queuing.

The acronym is a nod to electronic music culture. The system exists to keep the music going at parties without being physically tied to equipment.

---

## Install

Installs `mdma` (CLI) and `mdma-tui` on macOS (arm64) and Linux (x86_64). Needs only curl.

```bash
curl -fsSL https://raw.githubusercontent.com/johlrogge/modular-digital-music-array/master/scripts/install-mdma.sh | bash
mdma node select   # pick your MDMA node on the network
mdma ping          # check the node answers
```

If you installed an old version with cargo, remove it first with `cargo uninstall mdma-cli`. An old `~/.cargo/bin/mdma` would shadow the new one on PATH.

You can also install from the console: Settings → System → Command line shows a copy-paste command for your node and version, with a choice of "Just for me" (`~/.local/bin`, no password) or "For all users" (`/usr/local/bin`, asks for your Mac password). It uses the installer's `--prefix` and `--node`, so the node is remembered. To update later, run `mdma self-update` (see [Updating the CLI and the TUI](#updating-the-cli-and-the-tui)).

For a specific version, `--prefix DIR`, `--node NAME` or a user-writable install dir, see [Installing on macOS (arm64) and Linux (x86_64)](#installing-on-macos-arm64-and-linux-x86_64). The installer prints shell completion setup for your shell; see also [Help, errors and completions](#help-errors-and-completions).

---

## What it does

MDMA runs headlessly on a Pi 5 with an NVMe drive. You control it from your laptop over the network.

```bash
# Search — implicit AND, all filters composable
mdma search --artist CBL --bpm "128+-4"

# Filter by role, energy, and key — new in 0.25.0
mdma search --role banger --bpm "128+-3" --key "8A+-1"
mdma search --energy "8..10" --genre Techno

# Keys: 8A, 1m, Am, "A minor" (exact); 8A+-2, 8A+2, 8A-1 (steps round the Camelot
# wheel in one letter, or the relative key: 6A 7A 8A 9A 10A 8B); add d for any path
# (8A+-2d also takes 7B, 9B); ,+7 adds a power jump (8A+-1,+7 adds 3A);
# 6A..10B (numbers clockwise, letters A or B)

# Filter by when tracks were added (date expressions: ~ = today, ^week = start of week)
mdma search --added "^week"

# Compose with dmenu for keyboard-driven browsing
mdma search fact-values-for Artist | dmenu | xargs -I{} mdma search --artist {}
mdma search --artist CBL | dmenu | mdma queue append -

# Pipe composition: search → sort → queue
mdma search --artist CBL | mdma sort title -a - | mdma queue append -

# Export a set of tracks as AIFF (e.g. for Rekordbox import)
mdma search --bpm "128..132" --key "8A" | mdma export --lossless-format aiff --output ./rekordbox-prep/ -

# Playlists — create, populate, and compose with pipes
mdma search --genre Techno | mdma playlist new friday-night -
mdma search --genre Techno | mdma playlist append friday-night -
mdma playlist get friday-night | mdma queue replace -

# Find which playlists contain a track (or a set of tracks from stdin)
mdma search --artist CBL | mdma playlist contains --all -

# Stdin is read only when `-` is given, by every command; without it nothing is read
mdma search --bpm 120..130 | mdma mark -
mdma search --genre Techno | mdma search --year 2020..2024 -   # keep only tracks also on stdin
mdma playlist list | dmenu | mdma playlist get -   # playlist names on stdin
mdma search --artist CBL | mdma get -              # hashes on stdin: get, facts, fact add/retract,
mdma search --artist CBL | mdma facts -            # library track delete/restore, queue next/append/remove

# Mark the playing track "liked" (the default mark)
mdma mark

# Removable media (needs the optional mdma-usb plugin): what is attached, and what a recorder's
# card holds. Takes the recorder split at its file size are joined into one recording. Read-only.
mdma usb devices                    # DR-40X (unregistered, suggested: recordings)
mdma usb show DR-40X                # a kernel name (sda1) or a label, any case
# The same from the console: with mdma-usb installed the left menu has a "Drives" entry (a line per
# connected drive, a dot for ready / busy / needs attention, an eject button per line). Its page plans
# an import into the inbox, shows the plan (the CLI's words), starts it on OK, follows it, and ejects.

# Import a USB drive's music into the inbox, and make a drive safe to unplug — new in 0.56.0
mdma usb import --dry-run           # plan only
mdma usb import                     # copy into the inbox; ingest it from the console
mdma usb eject DR-40X               # unmounts; a USB stick is also powered off, a card reader only unmounted

# Upload files, a ZIP or a folder to the node by diff: what the node already has is skipped — new in 0.56.0
# (--dry-run); the upload itself goes over HTTP to the node's console, no SSH key — new in 0.58.0
# Needs a node on 0.58.0 (an older node refuses). --ssh-key, --ssh-user and --inbox-dir are gone.
mdma upload ~/Music/new --dry-run   # scan and show the plan, send nothing
mdma upload ~/Music/new             # send only the new files (progress on stderr, summary on stdout), ingest each as it lands; exit 1 if any failed

# The bin: tracks, playlists and recordings in one list — new in 0.59.0 (needs a 0.59.0 node)
mdma bin ls                         # all kinds; --kind track|playlist|recording, --json
mdma bin restore 3fa9c1d2           # a track's hash prefix, a playlist's bin id or a recording's uuid prefix
mdma bin purge 3fa9c1d2             # deletes the audio for good; a track keeps its facts (plays, cues, grid)
mdma bin empty --yes                # purge everything in the bin; without --yes it only states the counts

# Import a registered DR-40X card (runs on the node, idle priority) — new in 0.46.0
# Needs flac >= 1.5 (mdma-usb, mdma-library). flac uses cores-1 when nothing plays, one core while a
# deck plays (mdma-usb --playback-socket, default ipc:///run/mdma/playback.sock).
mdma recordings import              # "take ~X left · all ~Y left", "(N encoding)" while copying; Ctrl-C detaches
mdma recordings import --take FILE  # one recording (all chained parts of it), not the whole card — new in 0.49.0
mdma recordings import --status
mdma recordings import --stop       # abandons a copy in progress; an encode in progress finishes
mdma recordings list                # by recorder-clock time, each with "id 1b2c3d4e"; --json for scripts

# Delete, bin and restore — new in 0.51.0. Import skips binned and purged recordings and lists them.
mdma recordings delete 1b2c3d4e     # moves it to the bin
mdma recordings bin                 # lists the bin
mdma recordings restore 1b2c3d4e    # brings it back from the bin (a purged one only if the card still holds the files)
mdma recordings purge 1b2c3d4e      # deletes the audio for good: unshared takes, exports, render masters; covers and facts stay
mdma recordings empty --yes         # purges everything in the bin; both print the space freed

# Record a USB audio interface on the node (needs the optional mdma-capture plugin) — new in 0.52.0
# WAV parts at the Tascam's 2 GB cap, with a bit-exact clock verdict. After stop, mdma-usb takes the
# finished session into the recordings library (one recording with its parts); it appears once taken in.
mdma recordings record inputs
mdma recordings record start
mdma recordings record status
mdma recordings record stop

# Name and describe a recording (its id: the 8 characters after `id` in `list`, or enough of the
# start to be unique); the options left out
# stay as they are. The cover is a JPEG or PNG of at most 20 MB, sent to the node. `list` shows
# the title — new in 0.50.0
mdma recordings set 1b2c3d4e --title "Friday night" --artist "DJ Roger" --genre Techno
mdma recordings set 1b2c3d4e --date 2026-03-14 --cover ./cover.jpg

# Export a recording as one normalized file, for sharing (e.g. SoundCloud). The node joins the
# parts sample-exactly, raises the level until the peak reaches -1 dBFS, never lowering it
# (--normalize none|peak|peak:<dBFS>), converts and tags it (title, artist, date, genre,
# description, cover), then the file is downloaded, with resume, to the current directory as
# "<artist> - <title>.<ext>". Default: FLAC, at most 48 kHz and 24 bits.
# Formats flac|wav|aiff|mp3, with --rate, --depth, --bitrate. The render runs at background priority,
# never alongside an import, and is cached, so asking again is instant. Ctrl-C stops the render, or
# keeps a resumable part during the download. It warns when the file will be over 4 GB (SoundCloud's
# limit per file). Needs ffmpeg on the node (mdma-usb) — new in 0.50.0
mdma recordings export 1b2c3d4e
mdma recordings export 1b2c3d4e --format mp3 --bitrate 192
mdma recordings export 1b2c3d4e --format wav --depth 16 --normalize peak:-0.5 -o ~/soundcloud
mdma recordings export 1b2c3d4e --format aiff --rate keep --depth keep --normalize none

# Check Bandcamp for changed items; runs as a background job on the node — new in 0.37.0
mdma source bandcamp check-updates

# Retract Rekordbox-imported facts (origin must be named) — new in 0.37.0
mdma fact retract sha256:abc12345 --field role --value banger --origin Rekordbox

# Mark tracks piped on stdin with a named mark
mdma search --artist CBL | mdma mark banger -

# Remove a mark (liked unless a name is given)
mdma marked banger | mdma unmark banger -

# List tracks with any mark, or with one mark
mdma marked
mdma marked banger

# Hand-tag role and energy — new in 0.25.0
mdma fact set sha256:abc12345 role banger
mdma fact set sha256:abc12345 energy 9

# Import Rekordbox XML and land beat-grid / memory-cue facts — new in 0.25.0
mdma rekordbox import --enrich rekordbox.xml

# Same, with a TSV report of unmatched, weak and shared tracks (works with --dry-run)
mdma rekordbox import --enrich --report import-report.tsv rekordbox.xml

# Import from a rekordbox-exported USB stick (read-only) — new in 0.60.0
# Since 0.61.0 it also copies the audio a chosen playlist needs (--no-audio to skip)
# Since 0.63.0 the same import runs on the node from the console Drives page (see below);
# try --dry-run first
mdma rekordbox import --dry-run /Volumes/MYSTICK
mdma rekordbox import /Volumes/MYSTICK
mdma rekordbox import --only-playlist my-set /Volumes/MYSTICK

# Export to Rekordbox (cues, and the stored MDMA beat grid as TEMPO): a playlist, or tracks on stdin
mdma rekordbox export --playlist my-set
mdma search --artist CBL | mdma rekordbox export -

# Convert lossless sources to AIFF; MP3 and other lossy files stay as they are
# (--lossy-format converts those too; --format converts everything, with a warning per lossy file;
# since 0.63.0 --format warns when lossy tracks become AIFF/WAV, here and in `mdma export`)
mdma rekordbox export --playlist my-set --lossless-format aiff

# Hand the tracks without a beat grid to rekordbox for key and grid analysis, 20 GB at a time
# (no playlists are written; the batch is oldest added first; the rest is reported)
mdma rekordbox export --unanalysed --max-size 20G
mdma rekordbox export --unanalysed --playlist my-set

# The same set as a search (with --not: the tracks that have a grid)
mdma search --unanalysed

# The console's Settings > Library > Rekordbox page walks through both directions
# (export from rekordbox, import into MDMA, read MDMA's export in rekordbox) — new in 0.55.0

# List your Bandcamp playlists and import one (preview with --dry-run)
# Import runs as a background job on the node — new in 0.33.0
mdma source bandcamp playlists
mdma source bandcamp import-playlist my-playlist --dry-run
mdma source bandcamp import-playlist my-playlist --no-wait
mdma source bandcamp import-status

# Compute AudioHash (and PcmHash with --pcm) for existing tracks — new in 0.36.0
mdma library identity backfill --pcm
mdma library identity backfill --duration
mdma library identity status

# Find and merge duplicates; merged-away files go to /music/archive — new in 0.36.0
mdma library dedup
mdma library dedup --apply
# (the best copy is chosen the same way as on the console Duplicates page — 0.66.0)
# Compute the missing audio fingerprints on the node, then merge (implies --apply).
# The way to clean up duplicates of the same purchase that arrived two ways
# (e.g. a Bandcamp download and an upload of its AIFF). Slow: about half a minute
# per GB on a Pi. Run again to resume; Ctrl-C only stops following, the node carries on.
mdma library dedup --deep
mdma library dedup merge <winner> <loser> -y
mdma library archive
mdma library archive empty --yes

# Play history from the local replica, including plays from merged duplicates — new in 0.38.0
mdma plays sha256:abc12345
mdma plays --recent 20
mdma replica status

# Subscribe to live events (now playing, queue changes)
mdma subscribe
```

---

## CDJ sticks (Pioneer CDJ-2000/NXS)

`mdma cdj stick` makes a USB stick that a CDJ-2000 or CDJ-2000NXS plays without rekordbox
(ADR-045). It builds the stick on the laptop; the Pi path comes later.

```sh
mdma cdj stick friday-set --to /run/media/me/CDJ --dry-run
mdma cdj stick friday-set warmup --to /run/media/me/CDJ
mdma cdj stick friday-set --to /run/media/me/CDJ --replace
```

- **The stick:** FAT32 (the CDJ-2000 does not read exFAT). Other file systems get a warning.
- **What is written:** the tracks (tags, key, rating from energy, beat grid, hot and memory
  cues) and one playlist per `PLAYLIST` at the root, in order. A track in several playlists is
  downloaded once.
- **Key notation:** `--key-notation camelot|standard|open-key` (default: camelot). Camelot is
  `8A`, standard is letters with flats such as `Abm`, Open Key is `6m`. The summary says which
  was used.
- **Audio:** downloaded from the node as plain AIFF, at most 48 kHz, 16 or 24 bits. A file of
  another rate (for example 32 kHz) is skipped and reported, and the playlist entry is left out.
  Lossy sources (MP3, AAC) become 16-bit (dithered), here and in `mdma rekordbox export`;
  lossless keeps its depth.
- **Grid and cues:** a 4/4 beat grid becomes a constant grid; any other grid is left out (a wrong
  grid is worse than none). Hot cues 0 to 2 are the players' A to C, higher ones become memory
  cues, loops stay loops, and a cue at or past the end of the file is dropped. The report counts
  them all.
- **Waveforms:** computed from the AIFF written to the stick (150 entries a second: peak and
  low, mid and high bands), which reads each file once more. `--no-waveforms` keeps them flat
  and is faster. A track whose analysis fails gets a flat waveform, and the summary says how many
  tracks got a real one and how many fell back. The mapping is cdj-media 0.2.0's, calibrated
  against rekordbox's own waveforms on the mono sum (L+R)/2 of the channels.
- **Tempo:** a track with a BPM but no beat grid still shows its BPM on the players; the summary
  counts those tracks.
- **Artwork:** each track's cover is fetched from the node and put on the stick as a 240 by 240
  baseline JPEG (scaled to fill, centre-cropped). A track without a cover, or with one that cannot
  be decoded, has no artwork; the summary counts how many have it and how many covers could not
  be used, and never fails the stick for it. `--no-artwork` skips the covers (faster).
- **Existing sticks:** a stick that has `PIONEER/` or `Contents/` is refused unless you give
  `--replace`, and then only those two folders are replaced. The players' history on the stick
  is lost. Everything is downloaded to `.mdma-cdj-staging/` on the stick and the export is built
  in memory first; the old content is deleted only after that succeeded.
- **`--dry-run`:** checks the stick (file system, existing export, free space) and prints what
  would happen, writing nothing.

---

## Waveform envelopes for cdj-media

`mdma waveform analyse` computes the waveform envelope that cdj-media writes into a CDJ stick. It
works on local files and needs no node.

```sh
mdma waveform analyse track.aiff --out waveforms
mdma waveform analyse *.aiff --out waveforms
```

It reads integer PCM AIFF/AIFF-C and FLAC, and writes `<DIR>/<file stem>.waveform.json` for each
file. A file that fails is reported and the others are still done (exit code 1).

- **Entries:** 150 per second. Entry `i` covers frames `floor(i*rate/150)` up to
  `floor((i+1)*rate/150)`, and there are `ceil(frames*150/rate)` entries.
- **`peak`:** the largest absolute sample in the window over all channels, 0 to 1 with 1 at full
  scale.
- **`low`, `mid`, `high`:** the same peak after splitting each channel into bands with 2nd-order
  Butterworth filters (RBJ biquads, Q = 1/sqrt(2)): low below 200 Hz, mid 200 Hz to 2.5 kHz,
  high above 2.5 kHz.
- **`rms`:** `sqrt(mean(x^2))` over every sample of every channel in the window.
- **JSON:** `format` (`mdma-waveform-envelope`), `version` (1), `source` (file name),
  `source_sha256` (of the file's bytes), `audio_hash` (the file's AudioHash), `sample_rate`,
  `channels`, `frames`, `per_second` (150), `crossovers_hz` (`[200, 2500]`), and the five planes
  (`peak`, `low`, `mid`, `high`, `rms`), rounded to 4 decimals.

The analysis is the `waveform` component (`components/waveform`): pure, with no file I/O and no
decoder, so a track can be fed in chunks.

---

## Mac network drive (optional `mdma-share` plugin)

Install `mdma-share` from the console's Updates page (Optional plugins). It runs a small Samba
server of its own (`/etc/mdma/smb.conf`; the system `/etc/samba/smb.conf` is not used) at low CPU and
disk priority, and advertises the node with Avahi.

On a Mac: Finder, Network, pick the node (or Go, Connect to Server, `smb://<node>.local`), and
connect as Guest. Two shares:

- **inbox** (read and write): drop music files or whole album folders here. They appear in Settings,
  Add music, exactly like an upload from the console (a file in a folder is listed as
  `Artist/Album/01 Track.flac`); press Ingest all there. Nothing is ingested automatically. Hidden
  files (`.DS_Store`, `._*`) and files that are not audio (a folder's cover picture) are ignored. A
  folder is removed once its audio is ingested or removed and nothing is left in it; a folder that
  still holds a cover, an `.nfo` or other non-audio files stays. Known issue (#195): a folder is not
  removed when you delete its last non-audio file afterwards; delete the empty folder by hand.
- **music** (read only): the library tree `Artist/Album/NN - Title.flac` (the `by-artist` folder), to
  browse and open tracks in other apps. Nothing can be changed or deleted through it.

Access is guest only: anyone on the LAN can write to the inbox, with no size limit. That is the same
trust as console upload and the gateway; a password is later work. SMB1 is off (SMB 2.1 and newer). Check the config on a node with
`testparm -s /etc/mdma/smb.conf`.

---

## Architecture

```
Your laptop (mdma CLI)
        |
        | TCP port 5555
        v
  mdma-gateway          — single entry point, routes all requests
        |
        | local IPC (nng)
   -----+-----+----------+------------+
   |         |           |            |
mdma-library  mdma-playback  mdma-bandcamp  /run/mdma/sources/*.sock
                   |                        (auto-discovered sources)
              mdma-audio        — file playback source (ipc:///run/mdma/streams/audio.sock)

mdma-acid                — standalone fact-writing service (ipc:///run/mdma/acid.sock)

mdma-console             — web UI on port 80
Event bus (port 5556)    — pub/sub for live clients
```

Service startup order: mdma-library → mdma-audio → mdma-playback

The library is a content-addressed blob store with an immutable fact stream (`stainless_facts`). Every track attribute — artist, BPM, key, play history — is a typed fact appended to `facts.jsonl`. Nothing is ever overwritten. Fact writes go through `mdma-acid`, a dedicated service that owns the `facts.jsonl` file and accepts batched writes from any other service via IPC.

Audio path: FLAC/MP3 → Symphonia decoder (std::thread) → rubato resampler (only when the output cannot take the track's rate) → PipeWire stream at the track's own rate → iFi USB DAC (ADR-041)

---

## Workspace members

This is a [Polylith](https://polylith.gitbook.io/polylith/) workspace. Deployable services live in `projects/`; shared logic lives in `components/`; abstract base traits live in `bases/` (client, service, http_server, tui, bevy-app).

| Service (project) | Description |
|-------------------|-------------|
| `mdma-beacon` | Provisioning server — installs and configures MDMA on a fresh Raspberry Pi, with optional wifi (ethernet preferred, wifi fallback). Takes several SSH public keys (one per line) and an optional local console password for admin. Serial console on the Pi 5 debug connector (ttyAMA10, 115200), e.g. `picocom -b 115200 /dev/ttyACM0` with a Raspberry Pi Debug Probe |
| `mdma-admin` | System-level operations service (EEPROM, reboot) — root-owned, IPC socket `0660 root:mdma` |
| `mdma-gateway` | Single TCP gateway (port 5555) routing to all internal IPC services |
| `mdma-library` | Library service — content-addressed storage and fact-based metadata |
| `mdma-acid` | ACID service — standalone append-only fact stream writer |
| `mdma-playback` | Queue manager — drives audio sources via StreamClient; persists queue to `/metadata/queue.json` |
| `mdma-audio` | Audio playback source — wraps PlaybackEngine (Symphonia + rubato + PipeWire), speaks `stream_source_protocol` over NNG; the package ships a PipeWire allowed-rates config |
| `mdma-usb` | USB source (optional plugin, `tags="mdma-plugin"`, not installed by provisioning; install it from the console Updates page, "Optional plugins") — answers `Describe` as the source `usb` and lists the removable media attached to the node (`mdma usb devices`, `mdma usb show`), read-only; `mdma usb register --profile` registers a card (DR-40X is the default profile), and `mdma recordings import|list` imports a registered DR-40X card as verified FLAC under `/music/recordings/takes` (ADR-039); playback of recordings follows. Needs `mdma-admin` to list, mount and unmount media, and `flac` >= 1.4 |
| `mdma-capture` | Live capture (optional plugin, `tags="mdma-plugin"`, installed from the console Updates page like `mdma-usb`) — records a USB audio interface on the node as WAV parts at the Tascam's 2 GB cap, with a bit-exact clock verdict; `mdma recordings record start\|stop\|status\|inputs` (ADR-044) |
| `mdma-share` | Mac network drive (optional plugin, `tags="mdma-plugin"`, installed from the console Updates page) — its own Samba server (SMB 2.1+, guest) with an `inbox` share that takes files like a console upload and a read-only `music` share of the Artist/Album tree; see [Mac network drive](#mac-network-drive-optional-mdma-share-plugin) (#189) |
| `mdma-tui` | Terminal UI — multi-pane tabs (nnn-style, `1`–`5`/`6`–`0`), field-aware search grammar (`:artist`, `:bpm`, `:added`, …), DJ shortcuts (`A`, `P`, `d`/`p`, `u`), modal keybindings, command palette, live queue sync, intelligent column compression, own theme colours on every terminal (`MDMA_TUI_COLORS=truecolor\|24bit\|256` overrides detection) |
| `mdma-bandcamp` | Bandcamp source — collection sync into the library inbox, fan playlist listing/fetching, and background playlist import jobs for `mdma source bandcamp` |
| `mdma-console` | Web management console — player controls, Play now from any state (row quick button, Shift+Enter; atomic QueueNow), search with mix-well key filter, queue, playlist workbench with preview timeline and seek, marks/hearts, energy filter/column/editing, playlist bin, Bandcamp playlist picker and sync, "Add to playlist", Settings pages (speakers, theme, key notation), upload, export, Recordings page (cover and metadata, edit, export and download, bin with Undo, restore, purge, Listen in the browser with seeking, Record panel when mdma-capture is installed), Settings > Library > Rekordbox guide (export from rekordbox, import into MDMA, read MDMA's export in rekordbox), Settings > System > Command line (installs `mdma` and `mdma-tui`) |
| `mdma-cli` | CLI — search, queue, playlists, playback, export, subscribe, marks, Bandcamp playlist import, play history, local fact replica, offline shell completions |
| `dj-workspace` | Bevy GUI app (laptop-only, not packaged for Pi) — playlist browser and BPM/Key/Role/Energy candidate finder with sortable results; connects via gateway (`dj-workspace --node <host>`) |

**Key components** (shared libraries):

| Component | Description |
|-----------|-------------|
| `date_expression` | Relative date syntax parser used by all date-based queries (`~`, `^`, `$`, `+/-N`, `/`-separated components) |
| `library_search` | Composable `TrackQuery` with string, numeric, duration, key, and date filters |
| [`playback_engine`](components/playback_engine/README.md) | Real-time audio: Symphonia decoder + rubato resampler + PipeWire output. Single-track model (`Option<Track>`). |
| `stream_source_protocol` | `StreamCommand`/`StreamResponse`/`StreamTrackInfo`/`StreamPlaybackState` — protocol between playback and audio source services |
| `music_primitives` | BPM, Key, Mode, TrackRole types |
| `music_facts` | `MusicValue` fact variants: BPM, Key, BeatGrid, MemoryCue, Role (TrackRole), Energy (1–10), and more; `FactOrigin` provenance enum |
| `storage_primitives` | Type-safe `ByteSize` |
| `media_protocol` | Command/Response protocol between CLI and services |
| `private_file` | Atomic writer for credential files (unique temp file, fsync, rename, exact mode; symlinks at the target are replaced) |
| `wifi_config` | Validated SSID, passphrase and country types; WPA PSK derivation and wpa_supplicant config rendering |
| `rekordbox_roundtrip` | Maps rekordbox beat-grid anchors and position marks to/from MDMA facts; used by `mdma rekordbox import --enrich` and `mdma rekordbox export` |
| `pioneer_export` | The only user of cdj-media: maps tracks to its `NewTrack` and builds a CDJ stick (`build_stick`); used by `mdma cdj stick` |

---

## Getting started

```bash
# Enter reproducible dev environment (Nix/devenv)
devenv shell

# Build everything (Polylith workspace)
cargo polylith cargo --profile dev build

# Run all tests
cargo polylith cargo --profile dev test

# Watch mode: check → test → build → clippy on save
just watch
```

Cross-compile and deploy to a Raspberry Pi:

```bash
just beacon-cross       # cross-compile beacon for aarch64
just deploy-dev         # build and deploy all services to welcome-to-mdma.local
just deploy-library mdma-stage2.local   # deploy one service; the host is required (argument or PI_HOST)
just deploy-library mdma-johlyroger.local --production   # production (alias pi) needs --production after the host
```

Deploy recipes use the project ssh config with BatchMode, so they never hang on a host-key prompt. Hosts, deploying, power, hangs and reinstall are in the [runbook](docs/runbook.md).

From the laptop on the same network, the CLI finds nodes on its own:

```bash
mdma node list      # discover nodes (confirmed by Identify)
mdma node select    # pick and remember one
mdma ping
```

`MDMA_NODE` and `--node` still override discovery:

```bash
export MDMA_NODE="mdma-909.local"
mdma ping
```

`--node` and `MDMA_NODE` take `host[:port]` (port 1-65535). A bad `--node` is a usage error (exit 2). A bad `MDMA_NODE` is reported only when a command needs a node; it exits 1 and names the variable.

### Updating the CLI and the TUI

`mdma self-update` replaces the `mdma` and `mdma-tui` installed next to the running `mdma` with the release that matches your node (macOS arm64 and Linux x86_64). It downloads the release's tarball and `SHA256SUMS` from GitHub and refuses to change anything if the checksum does not match.

```bash
mdma self-update            # the version of the connected node
mdma self-update --check    # only say: mdma 0.63.1 → 0.69.2
mdma self-update --latest   # the latest release
mdma self-update 0.63.0     # a given release
```

Without a node that answers, the latest release is used, and it says so. Already at the target version, it says so and exits 0. If the install directory is not writable (for example `/usr/local/bin`), it tells you to run `sudo mdma self-update <version>`; it never runs sudo itself. In `mdma-tui`, `U` (or `:update`) does the same: it leaves the screen, runs `mdma self-update`, waits for Enter and starts the TUI again.

### Help, errors and completions

```bash
mdma search --help      # help for one command (there is no `mdma help <cmd>`)
mdma source bandcamp --help   # `source NAME --help` shows the source group's page
mdma --version          # prints "Version: x.y.z"

# Shell completions: bash, zsh or fish (install one)

# bash (on macOS this needs bash-completion@2)
mkdir -p ~/.local/share/bash-completion/completions
mdma generate-completions bash > ~/.local/share/bash-completion/completions/mdma

# zsh
mkdir -p ~/.zfunc
mdma generate-completions zsh > ~/.zfunc/_mdma

# fish
mkdir -p ~/.config/fish/completions
mdma generate-completions fish > ~/.config/fish/completions/mdma.fish
```

For zsh, also add these two lines to `~/.zshrc` if they are not already there, before any existing `compinit` call:

```zsh
fpath=(~/.zfunc $fpath)
autoload -Uz compinit && compinit
```

Completion reads a local replica of the node's fact log, so it needs no network: mark, playlist and source names and search filter values complete offline. A background `mdma replica sync` refreshes it. `mdma replica status` shows it and `mdma replica reset` deletes it.

`generate-completions` is hidden from `--help`. elvish and PowerShell completions are no longer provided. Regenerate any completion script you installed earlier.

Bad argument values are rejected while parsing, before anything connects, with the parser's error text and exit code 2. Runtime failures (node unreachable, service error) exit 1. Track hashes on the command line need at least 8 lowercase hex characters, with an optional `sha256:` prefix. A date option value that starts with a dash must be glued to the flag: `--added=-7` (`--added -7` is rejected).

---

## Installing on macOS (arm64) and Linux (x86_64)

Quick install is at the [top](#install). Every `vX.Y.Z` release publishes `mdma-macos-arm64.tar.gz`, `mdma-linux-x86_64.tar.gz` and `SHA256SUMS` as GitHub release assets. The installer needs only `curl`, `tar` and `shasum`/`sha256sum` (no `gh` CLI, no login), verifies the checksum, and installs to `/usr/local/bin/` by default.

```bash
# Install a specific release
curl -fsSL https://raw.githubusercontent.com/johlrogge/modular-digital-music-array/master/scripts/install-mdma.sh | bash -s v0.69.2

# Install to a user-writable location (no sudo), and remember your node
curl -fsSL https://raw.githubusercontent.com/johlrogge/modular-digital-music-array/master/scripts/install-mdma.sh | bash -s -- --prefix "$HOME/.local/bin" --node mynode
```

Options: `[vX.Y.Z]` (default: latest), `--prefix DIR` (default `/usr/local/bin`, created if missing, sudo only when needed; `MDMA_INSTALL_DIR` still works) and `--node NAME` (runs `mdma node select NAME` afterwards; a failure only warns). For a `--prefix` under your home directory that is not on PATH, the installer appends one line marked `# added by mdma installer` to `~/.zprofile` (once) on macOS or zsh; open a new terminal afterwards. Intel Macs are not supported yet.

`scripts/install-mdma-macos.sh` still works and forwards to `install-mdma.sh`. The Linux binaries are built against glibc 2.31, so they run on current distributions and not only on Nix systems.

Or build from source:

```bash
cargo polylith cargo --profile dev build --release --bin mdma
cp target/release/mdma /usr/local/bin/
```

---

See [ROADMAP.md](ROADMAP.md) for detailed status and planned work.

---

## What's new in 0.69

**Use "Update all" on the node** and run `mdma self-update` for the CLI. **Re-export an MDMA stick made before v0.69.0 before importing it.** The next rekordbox stick import re-reads bar 1 from rekordbox's first beat: run `mdma rekordbox import --dry-run <stick>` first.

- **Make rekordbox's cues yours:** `y` in the editor adopts them, `Y` goes back after a confirm, and the head says whose they are. Re-imports keep adopted cues.
- **One transport keymap** for the deck and the editor, hot cue slots in capitals (`mA`, `'A`, `dA`), and loops from a `v` selection.
- **Play a recording on the node**, with "Back to" the track you were on; listen along goes from track to track without a gap.
- **Fixes:** bar 1 from rekordbox's first beat, MDMA's stick lists rekordbox's beats, the editor reaches 0:00 and no longer jumps there, and playback reloads a track paused after mdma-audio restarts.

---

## What's new in 0.68

**Use "Update all" on the node** and run `mdma self-update` for the CLI. The console now needs Chrome 129, Safari 26 or Firefox 148 or later.

- **Lossless uploads are stored as uploaded by default (ADR-074):** an AIFF or WAV is listed and playable in about a second. Settings > Add music > "Store lossless files" switches to "compressed to FLAC"; FLAC files already stored are unchanged.
- **The console's pages run on utsikt:** every page but Recordings and the editor's timeline. Up next gains drag to reorder and swipe from anywhere in a row, and its edits resolve tracks 1000 at a time.
- **Faster ingest:** the conversion uses every core but one while nothing plays, and the library logs each ingest's phases.

---

## What's new in 0.67.1

**Use "Update all" on the node** and run `mdma self-update` for the CLI.

- **Steady-tempo tracks get grids:** the grids-only re-read no longer declines them as variable. Grids fit within 0.75 ms of every rekordbox beat, and copies within 2 ms count as one grid. Re-run `mdma rekordbox import <stick> --grids-only` (dry run first) to pick up grids that were declined before.

---

## What's new in 0.67

**Use "Update all" on the node** and run `mdma self-update` for the CLI.

- **Beat grid editor in the console:** edit hot cues A–H, memory cues and loops. Delete with `d` plus a key (`dA`–`dH` hot cue, `dd` on the beat, `dm` memory cue). A keymap legend lists the keys. Drag or use the wheel to scroll, with the overview box following; click or space plays and pauses.
- **Waveforms look like rekordbox's CDJ-3:** calibrated band heights, a two-tone mid band, a 1200-column overview and display profiles (ADR-054).
- **Exact beat grids (ADR-069):** grids are stored at nano-BPM and nanosecond precision, so long or slow tracks are no longer declined as "variable tempo". `mdma rekordbox import <stick> --grids-only [--dry-run --report grids.tsv]` re-reads only the stick's beat grids, never its audio, and upgrades stored grids to the exact form.
- **USB:** USB SSDs are treated as media, and system disks are guarded by device number.
- **Recordings fixes:** ZIP safety, an upload timeout, and the Saving mark.
- **Console TypeScript build** via esbuild (ADR-068).

---

## What's new in 0.66

**Use "Update all" on the node** and run `mdma self-update` for the CLI.

- **Play without a speaker:** if the node's speaker can't be opened or stops while a track is loaded, the node keeps playing silently and shows as muted. Position, gapless playback, track ends and play counts keep working, so browser headphones and listen-along still work. It never switches back to a speaker by itself: unmute, choose a speaker or restart to try again. The console's progress bar and headphones follow the node's position, so they keep running meanwhile.
- **Choose which duplicates to keep:** each copy on the Duplicates page has a Keep switch. Switched-off copies merge into the first kept copy, and at least one copy is always kept. The best copy is preselected (every equally good copy if the library can't tell). Keeping several copies doesn't mark them "not duplicates", so they appear again at the next check. Groups come 50 to a page with "Merge this page"; "Merge all" is gone. `mdma library dedup` picks the best copy the same way.
- **Rekordbox stick import reads sticks with cdj-media 0.5.0:** stick problems are reported in cdj-media's wording, misplaced playlists are imported at the top level, and a "date added" that isn't a date gets a warning.

---

## What's new in 0.65.1

**Use "Update all" on the node** and run `mdma self-update` for the CLI.

- **Faster stick import on a converted stick:** AIFF and WAV files on the stick are matched to library tracks by their header (same channels, length within 20 ms) instead of by file size. rekordbox converts FLACs to AIFF, often 24-bit and with artwork, so most known tracks used to be read in full.

---

## What's new in 0.65

**Use "Update all" on the node** (library, gateway, console and the mdma-usb plugin together) and run `mdma self-update` for the CLI. 0.64.0 was tagged but never published, so 0.65 also includes everything from 0.64 below.

- **Faster rekordbox stick import:** a stick file is read at most once. Files hashed before aren't read again, and tracks that probably match a library track are applied without reading the file. The rest is copied once into a hidden staging folder, checked, then kept or deleted. Progress per phase shows MB/s. "Check these too" (or `mdma rekordbox import --verify`) reads the probable tracks anyway.

---

## What's new in 0.64

Never published as its own release; included in 0.65.0.

**Use "Update all" on the node** so the library, gateway and console are on 0.64.0 together, and run `mdma self-update` for the CLI.

- **Find duplicates in the console:** Library > Manage > Find duplicates lists groups that need your decision first, then safe groups, with details per copy. Choose the copy to keep and Merge; "Merge all" handles the safe groups. The other files go to the archive.
- **Exclude single tracks in the stick import:** every track in the review has an Import tick. An excluded track gets no audio and no facts.

---

## What's new in 0.63

**Upgrade the node and the CLI together.** Use "Update all" on every node (including mdma-usb) and run `mdma self-update`.

- **Rekordbox stick import on the node:** plug a rekordbox USB stick into the node and open the console Drives page (mdma-usb). It offers "Import from rekordbox stick" and shows a plan summary. A paged review follows: playlists (all or chosen, with a fast lane "first"), tracks in no playlist (all or none), kinds (playlists, cues, energy, metadata, audio), changes per section and buckets. Nothing starts on plug-in; Start begins the import, progress is shown, and "You can remove the stick now" appears once all audio is sent. A drive the plug-in does not recognise gets "Import as rekordbox stick".
- **CLI shares the logic:** `mdma rekordbox import <stick>` runs the same host logic as the console. Use `--dry-run` first.
- **Lossless-only export conversion:** `mdma rekordbox export --lossless-format <fmt>` converts only lossless tracks; lossy stays lossy. `--format` warns when lossy tracks become AIFF/WAV (shared with `mdma export`).
- **CDJ stick:** lossy tracks still go to the stick as AIFF. Keeping MP3 as MP3 waits for cdj-media (ADR-045).

---

## What's new in 0.62

**Upgrade the node and the CLI together.** There are new mute commands and events. Use "Update all" on every node and run `mdma self-update`.

- **Mute the node:** the speaker icon in the player bar (next to the listen-along headphones) mutes the node's output. The node keeps playing on its selected speaker in silence, so position, play history and output health carry on. Ideal with listen-along when the amp should stay quiet. Mute is remembered across restarts. On phones it is in the full player. CLI: `mdma playback mute` and `mdma playback unmute`; `mdma subscribe` shows mute changes.
- **Clearer "no output" state:** when the audio output is down, the player bar says "No audio output · choose a speaker" and links to Settings → Speakers. The speaker icon no longer links there.
- **Tolerant events:** playback events from a newer node no longer break older readers' event handling going forward.
- **CI/release:** CLI release binaries build only on version tags, and a release is published once master's tests for the same commit pass.

---

## What's new in 0.61

**Upgrade the node and the CLI together.** Several messages between them changed (a new match tier, the stick import protocol, new TrackInfo fields). Use "Update all" on every node and run `mdma self-update`. An older node gets a warning from the new CLI's exports.

- **Listen along on this device:** the headphones toggle next to Speakers makes the browser play what the node plays. It follows track, pause, seek and preview. The old "Play locally" track player is gone; recordings keep theirs (ADR-064).
- **Rekordbox stick import copies audio:** `mdma rekordbox import <stick>` copies the tracks a chosen playlist needs. It never copies tracks the library already has, including AIFFs of your FLACs and MDMA's own exports. Per library track it applies BPM, key, grid, cues, energy, metadata and My Tags, and it writes playlists (missing entries as `# missing:` lines, capped at 20). Flags: `--only-playlist`, `--first-playlist`, `--orphaned`, `--skip`, `--no-audio`. Ctrl-C exits 130; exit 1 means a track broke.
- **Exports use current values:** the rekordbox XML export and `mdma cdj stick` take tags from the current library values (fixes stale year and comment). Album artist and ISRC now reach the stick.
- **`mdma upload` recognises known audio:** an AIFF or WAV of a track you already have is matched by its PCM hash and not sent again.
- **Recordings import:** `mdma recordings import --list [--json]` lists what is on a card, `--take -` reads from stdin, and `--take` help explains take names.
- **Playlists:** repair writes short ids, and ambiguous import entries heal themselves after dedup.
- **ACID:** entity reads go through an index (much faster) and the fact clock never goes backwards.
- **Internal:** per-source claims (ADR-063), stainless-facts 0.7, cdj-media 0.4.0.

---

## What's new in 0.60

Use "Update all" on every node, and update the CLI and TUI with `mdma self-update`. Do both together: the search protocol gained relative filters and key queries with `&`.

- **Import from a rekordbox USB stick:** `mdma rekordbox import <stick-root>` reads the stick read-only (`export.pdb` and analysis files), matches tracks by file hash first and then by metadata, and imports BPM, key, beat grids, cues, energy (from ratings) and playlists. A folder without `PIONEER/rekordbox/export.pdb` is refused. mdma-usb recognises such a stick when it is plugged in and never registers it; nothing is written to it.
- **Every rekordbox key notation is understood:** classic (with ♯/♭ and enharmonic spellings), alphanumeric (Camelot) and Open Key. A key that cannot be read is named in the report.
- **One import pass for XML and stick:** each library track is decided once, the report is structured, and a terminal shows a progress line. A repeated import of the same data reports 0 writes. Playlists keep a `# missing: …` line where a track could not come in.
- **Analysis helpers:** `mdma rekordbox export --unanalysed` exports only tracks without a beat grid, `--max-size 20G` caps an export by total size and reports what is left, and `mdma search --unanalysed` and a console "Analysis" filter list the same tracks. Beat grids record how they were obtained (rekordbox stick or XML).
- **BPM as centre ± tolerance:** in the console (122 ±4 BPM or 128 ±2%, default ±5) and in `mdma search --bpm 128+-2%`. Saved BPM range filters convert once.
- **Workbench cursor and relative filters:** the playlist has an insertion cursor that follows the selected track; adding inserts at the cursor and moves past what was added (Escape returns it to the end). BPM and key filters can follow the cursor: tracks within tolerance of the midpoint of the neighbours' BPM and whose key mixes with both. Choose Both, Track before or Track after.
- **Fixed:** dry runs no longer count or list grid writes the real run would not make (#204), and an unlabelled rekordbox cue no longer replaces the label of the same cue imported earlier.

---

## What's new in 0.59

Use "Update all" on every node, and update the CLI and TUI with `mdma self-update`. Do both together: clients older than 0.59.0 cannot read a playlist or an upload plan that contains a purged track. The gateway and the library are deployed together (the library package depends on the gateway).

- **The track bin (ADR-055):** "Move to bin" ends every track's menu and is on album and artist pages. It acts at once and offers Undo (one Undo for a whole set).
- **One Bin page at `#/bin`** for tracks, playlists and recordings, with Restore, Purge and one "Empty bin". Emptying is irreversible and is confirmed with counts and sizes.
- **Purging a track deletes its audio for good but keeps its facts:** plays, cues, grid and the Bandcamp item, so it is not downloaded again. Playlists are not rewritten; a purged line shows as "Purged: add the file again to bring it back".
- **Upload and USB import skip purged files and say why.** Adding the track's own file again restores it. Dedup never picks a purged copy as the winner.
- **`mdma bin ls|restore|purge|empty --yes`** works on all three kinds (`--kind track|playlist|recording`, `--json`). `library track delete|restore`, `playlist bin …` and `recordings bin …` still work.

---

## What's new in 0.58

Use "Update all" on every node, and update the CLI with `mdma self-update`. Both are needed: the new `mdma upload` talks to a 0.58.0 node, and an older node refuses it.

- **`mdma upload` sends a folder over HTTP, only the new files:** it sends what `--dry-run` shows as new (single files and ZIPs too) and ingests each file as it lands. It is checked by SHA-256, retries, times out a stalled transfer and stops on a full disk, so it holds up on wifi. Progress goes to stderr, a summary to stdout; exit 1 if any file failed.
- **scp is gone:** `--ssh-key`, `--ssh-user` and `--inbox-dir` are removed from `mdma upload`; old command lines get a usage error.
- **Every track list looks and works the same** in the console: library, Up next, albums, artists, Marked, playlists and the playlist editor. Up next now shows BPM, key and energy and has the full track menu. The drag handle is always on the left.
- **Resizable columns:** drag a header edge; the width is remembered per list; double-click resets it.
- **Narrow windows:** columns drop out by priority, action buttons become icons, and compact rows wrap titles to two lines. Hover shows the full title.
- **Rekordbox import matches more tracks:** it also pairs tracks whose artist/title split differs, or whose title is a file name with no artist, when the words and the duration (±2 s) agree.

---

## What's new in 0.57

Use "Update all" on every node. After updating, update the CLI with `mdma self-update`.

- **CDJ stick waveforms match rekordbox:** they are taken from the mono sum (L+R)/2, as rekordbox draws them (cdj-media 0.2.0). `mdma waveform analyse` now always writes mono-sum envelopes.
- **Rekordbox is the master for beat grids:** the import takes rekordbox's grids, including grids at 0 ms, and lists every grid it changes or keeps (old to new, with the reason) and any conflict.
- **Newer fact kinds are tolerated:** readers accept fact kinds from newer versions, and services can attach their own facts to the library.

---

## What's new in 0.56

Use "Update all". After updating, update the CLI with `mdma self-update`.

### CDJ sticks

- **Real waveforms:** calibrated against rekordbox's own (cdj-media 0.1.2).
- **Artwork:** each track's cover goes on the stick as a 240 by 240 JPEG.
- **BPM without a grid:** tracks with a BPM but no beat grid show their BPM on the players.
- **Keys in Camelot by default;** `--key-notation camelot|standard|open-key` changes it.
- **The INFO screen works.**

### USB drives in the console

- **Drives entry in the menu** (needs mdma-usb): a line per drive with its state: ready, copying, waiting for your OK (with an "i" for details) or needs attention.
- **Import a drive into the inbox:** plan it, start it, cancel it, dismiss the result.
- **Eject per drive:** the line shows "Ejected, safe to remove". A USB stick is powered off on eject; a card reader is only unmounted.

### Console plugins

- **Optional plugins bring their own console UI.** The Record panel now comes from mdma-capture.
- **"Optional" badge** on plugins in Updates.
- **Content Security Policy** on the console.

### CLI

- **`mdma usb import` and `mdma usb eject`.**
- **`mdma upload <PATH> --dry-run [--list]`:** shows the plan, which files the node already has and which are new. Nothing is sent. (The upload itself over HTTP came in 0.58.)
- **`mdma library dedup --deep`:** computes missing fingerprints, then merges.

### Library

- **WAV is stored as FLAC too,** like AIFF. AIFFs with BPM and key in TXXX tags now convert to FLAC.
- **Tags read the same everywhere:** every known tag field gives the same facts from AIFF/ID3, FLAC, MP4 and APE.
- **Dedup:** a purchase absorbs identical uploads.
- **Bandcamp:** a single-track purchase already in the library is not downloaded again.
- **Rekordbox:** the matcher no longer fails on tracks with an empty artist.
- **stainless-facts 0.5.1:** readers tolerate fact kinds from newer versions instead of failing.

---

## What's new in 0.43

### Bit-perfect playback, AIFF ingest, self-describing sources

- **Bit-perfect playback (ADR-041):** a track plays at its own sample rate when the output supports it, and is resampled otherwise. Switching outputs no longer plays at the wrong speed. `mdma playback get-output` shows the stream rate and whether it is bit-perfect or resampled, for example `44100 Hz (bit-perfect)`. The mdma-audio package ships a PipeWire allowed-rates config.
- **AIFF ingest:** AIFF files are converted in the background to verified lossless FLAC, keeping their metadata. Conversion outcomes are reported. Since 2026-12-07 WAV files are converted the same way (ADR-037): everything lossless is stored as FLAC, and a WAV that cannot be verified (float, for example) is stored as a WAV.
- **Self-describing sources:** sources answer Describe with their capabilities and config. Bandcamp owns its config through Get/SetConfig, and the console has generic `/api/sources` routes. The gateway relays source requests and replies raw.
- **Console:** one error wording and one poller across all views (ADR-040 step 1), and Swedish sort order.
- **Playback:** restoring the queue drops entries with invalid sources instead of rejecting the whole queue.
- **Quality:** a committed test and coverage baseline that may not regress. Coverage baselines come only from CI's measured artifact (see [quality/README.md](quality/README.md)).
- **ADR-038 (library layers) and ADR-039 (USB sources and recordings)** are proposed, not implemented.

**Upgrade notes:** BREAKING. `GetStatus` is replaced by Purchases `GetQueueStatus` in the source protocol. Upgrade all mdma-* packages together, by name. See CHANGELOG.md.

---

## What's new in 0.42

### New console only, rekordbox round-trip fidelity

- **Console:** every Settings page (Speakers, Theme, Add music, Bandcamp, Updates, About, Advanced) lives in the new console. The classic console is removed and `/classic` redirects to `/`. No more Google Fonts requests.
- **rekordbox export:** 16-bit sources stay 16-bit in AIFF/WAV; XML `BitRate`/`SampleRate` are read back from the exported file; AAC/M4A trailing encoder padding is trimmed; AIFF gets ID3 `TBPM` and `TKEY` without duplicate source tags. The stored MDMA beat grid is exported as `TEMPO`, and no `TEMPO` is written without a grid (ADR-005 amended).
- **rekordbox import:** tonality in any notation; `--report FILE` writes a TSV of problem tracks and playlist drops (works with `--dry-run`); placeholder grids from old exports and drifting multi-anchor grids are skipped; one grid per library track; accented file names decode correctly.
- **Tags and CLI:** tag keys in any notation and ID3 `TBPM`/`TKEY` become BPM/key facts; `mdma fact` accepts every key notation.

**Upgrade notes:** units provisioned before 0.26.1 must run `migrate-bootfs` before `xbps-install -Su` (#65, #128). Skipping it bricked prod on 2026-11-19. See CHANGELOG.md.

---

## What's new in 0.41

### Bandcamp playlist picker, Settings pages, better rekordbox grids

- **Bandcamp playlist picker:** pick from your Bandcamp playlists when linking, or make a "New playlist" from an unlinked one. Ambiguous matches add every candidate track. A link to a playlist that no longer exists is pruned, "Unlink from Bandcamp" (and `DELETE /api/playlists/:name/link`) removes a link, and (re)linking starts a fresh sync base (#123).
- **"Add to playlist ›"** in the track menu; partial adds skip duplicates and offer Undo.
- **Settings pages:** Playback, Library and System, with a Speakers page to pick the audio output, a Dark/Light theme and key notation. The full player shows album, BPM, key and duration under the title.
- **rekordbox import grids** are anchored on the true downbeat, take BPM from the TEMPO element and beats per bar from Metro; importing again retracts the superseded grid. Export no longer writes `BitRate` and `SampleRate` as 0 (#122).
- **Exact duration:** `mdma library identity backfill --duration` fills the new `DurationMs` fact; the console timeline uses it.
- **ADR-035** (service-owned facts on library subjects) is accepted; planned, not implemented.

**Upgrade notes:** none. See CHANGELOG.md.

---

## What's new in 0.40

### Playlist bin, energy, rekordbox ratings, Bandcamp playlist sync

- **Playlist bin** (ADR-033): deleting a playlist moves it to a bin, with Undo. The `#/bin` view restores, restores under a new name, purges or empties; `mdma playlist rm` bins, and `mdma playlist bin ls|restore|purge|empty --yes` manages it. Since ADR-055 the `#/bin` view holds tracks, playlists and recordings in one page with one "Empty bin" (`#/recordings/bin` goes there); "Move to bin" is in every track's menu and on album and artist pages, with Undo.
- **Energy in the console:** From/To filter, Energy column and sorts, set or clear per track or for all narrowed tracks (with Undo). `mdma search --energy` shares the check. Blanks sort last everywhere.
- **Rekordbox rating ↔ energy** (ADR-034): `mdma rekordbox import --enrich` merges stars into energy (stars × 2) with a three-way merge; local changes win, export writes stars back. Run import before export.
- **Bandcamp playlist sync** (ADR-032): link a local playlist to a Bandcamp one and Sync. Your local changes win, Bandcamp's changes are applied; it runs as a background job and ends with a toast with counts and Undo.
- **Preview timeline:** red bar lines, and Shift+←/→ jumps a bar.

**Known issues:** #121 (untagged track exported to rekordbox can't be matched on re-import), #118 (`rm` refuses a non-UTF-8 playlist file), and renaming, deleting or binning a linked playlist doesn't update its Bandcamp link yet. See CHANGELOG.md.

---

## What's new in 0.39

### Console playlist workbench, mix-well key filter, local reads

- **The console gets a playlist workbench:** browse and narrow the library and add tracks to a playlist in one view. Click a row to preview it (click again to pause, Back resumes what was playing); the previewing row shows a timeline with cues, bars, beat-step skipping and keys, and a click seeks, snapped to the beat. Seek also works in the main player. Playlists are in the left rail, you can create one, and each shows a cover mosaic.
- **"Replace queue"** replaces Up next and keeps the playing track.
- **Marks and hearts with macro marks** in the console (macro buttons are configured on the node, defaults "banger" and "opener"), a **key notation setting** (Musical, Camelot or Open Key, stored per browser), and **row keyboard navigation** (↑/↓ or `j`/`k`).
- **Mix-well key filter,** also in `mdma search --key`: `8A+-2` (Straight), a `d` suffix for any path, `,+7` for a power jump.
- **Local reads from the client replica** (ADR-030), through the shared `library_projection::search`.
- **0.39.1 fixes an upgrade bug:** upgrading from 0.38 or earlier no longer empties the playback queue.
- **The library repairs covers at startup:** it re-extracts art for cover facts whose file is missing or empty, and extracts art for tracks with no cover fact. The gateway no longer hangs on the NNG callback thread (#113).

**Upgrade notes:** none. Upgrade the mdma-* packages together, by name. See CHANGELOG.md.

---

## What's new in 0.38

0.38.1 fixes the portable Linux CLI build, so release tags publish the CLI tarballs again; v0.38.0 has no release assets.

0.38.2 makes the installer suggest `mdma node select` and print shell completion setup.

0.38.3 opens the README with an Install section.

### A local replica of the fact log, offline completion, play history

- **The CLI keeps a local replica of each node's fact log (ADR-021).** It lives under your cache directory. `mdma replica status` shows it and `mdma replica reset` deletes it. A hidden `replica sync` fills it with verified, resumable reads. It runs detached in the background when the replica is more than 30 s old and after commands that write; nothing syncs inline.
- **Shell completion works offline from the replica:** mark, playlist and source names, and artists, titles, albums, labels, genres and styles for the `search` filters and query. No network call.
- **`mdma plays HASH|-` and `mdma plays --recent N`** show play history from the replica, including plays inherited from merged duplicates.
- **`mdma library dedup` finds and finishes "unfinished merges"** left by old releases (`--apply` finishes them). Writers no longer revive merged-away tracks, and retracting a file path clears it from the index.
- **The ACID log has an epoch and supports pinned reads** (a rewritten log answers `StreamDiverged`). The gateway forwards only ACID reads; write through the library service.
- **The TUI uses its own theme colours on every terminal,** with a 256-colour fallback. `MDMA_TUI_COLORS=truecolor|24bit|256` overrides detection, for example over SSH.
- **CLI binaries are published as GitHub release assets** (macOS arm64 and portable Linux x86_64), with a curl-only installer (see "Installing" above).

**Upgrade notes:** Upgrade the gateway and mdma-acid together: a mismatched pair fails closed (pinned reads report "node too old"). Scripts that wrote facts through the gateway's ACID socket must go through the library. See CHANGELOG.md.

---

## What's new in 0.37.0

### Client-owned fact sources, stdin only with `-`, background update checks

- **Client-owned fact sources (ADR-020).** The library no longer knows specific sources; clients state their own. Rekordbox imports are `mdma` / `Rekordbox`, uploads are `mdma` / `Upload`. `mdma fact retract --origin <ORIGIN>` names the origin to retract, and a retract that matches nothing is reported as `NothingToRetract`. A retract matches value and source identity (tool plus origin kind), not the whole source (ADR-018). The library stamps its facts with the release version.
- **Merges keep plays, and `library track replace` carries facts like a merge** (ADR-017 phase 0).
- **The gateway is concurrent** and no longer resends a request.
- **Bandcamp:** `check-item` and `check-updates` read the live track count from the download page, and `check-updates` runs as a background job that handles rate limits.
- **mdma-cli on hicli 0.7:** errors name the flag, closed value sets are listed, and completions know them. In the devenv shell, `mdma-completions` provides them.
- **Breaking: stdin is read only when `-` is given.** `mdma mark` and `mdma unmark` without `-` act on the playing track; commands that only take stdin are a usage error without `-`. Example: `mdma search --bpm 120..130 | mdma mark -`.

**Upgrade notes:** BREAKING. Old CLIs do not understand `NothingToRetract`, and scripts that relied on implicit stdin need `-`. Upgrade all mdma-* packages together, by name. See CHANGELOG.md.

---

## Earlier unreleased changes (shipped in 0.37.0)

### Breaking: mdma-cli moves from clap to hicli 0.2 (ADR-015)

Bad argument values are now usage errors (exit 2, parser's error text) raised before anything connects; runtime failures exit 1. Scripts that parse the old messages or depend on the loosened values below need updating. See CHANGELOG.md for the full list.

### Marks replace bookmarks (ADR-016)

- **Marks** — `mdma mark [NAME]` marks the tracks whose hashes are piped on stdin with `-`; without `-` it marks the playing track. With no NAME it applies the default mark, "liked". `mdma unmark [NAME]` removes a mark the same way. `mdma marked [NAME]` lists tracks with that mark, or with any mark when NAME is left out; `mdma marked liked` lists only the default mark. Mark names are lowercase, 1-64 characters. Marks are stored as `Bookmarked` facts in the ACID store with `FactOrigin::User` provenance.
- **Breaking: `bookmark` and `bookmarks` are now aliases of `mark` and `marked`.** The `--scope` option and the HASH argument are gone; pipe hashes on stdin instead.
- **TUI mark keybinding** — in Playback mode, pressing `b` marks the playing track "liked". It reports "Marked liked" or "Already marked liked".

## What's new in 0.36.1

### Early facts are no longer skipped at startup

The library used to skip about 370 lines written by the first releases. They are now read: `HasAlbumArt` stored as `true`/`false` is read as present/absent, and the early play events `Played` and `Skipped` are read as `TrackStopped` (completed or skipped). This restores album-art flags and the earliest play history on existing libraries. The facts log is not rewritten, and new facts use the current format. See CHANGELOG.md.

---

## What's new in 0.36.0

### Identity backfill, duplicate merge and archive

`mdma library identity backfill [--pcm] [--no-wait]`, `status` and `cancel` compute AudioHash, and PcmHash on request, for existing tracks, at low priority. AudioHash is now computed at ingest.

PcmHash v1 (ADR-012) is a container-independent identity hash over decoded lossless samples (FLAC, WAV, AIFF); `--pcm` computes it.

`mdma library dedup` lists duplicate groups: automatic, or needs confirmation with reasons (ADR-013). `--apply` merges the automatic groups; `mdma library dedup merge <winner> <loser>... [-y]` merges a confirmed group. Latest fact wins per attribute, the newest copy is kept, ItemIds are unioned, and play history follows `Replaces`. A re-downloaded copy of the same purchase with the same audio now merges automatically at ingest.

Merged-away files go to `/music/archive/`, never deleted directly. `mdma library archive` lists them; `mdma library archive empty [--yes]` is the only way to delete them permanently, and it deletes only what was listed.

Bandcamp sync defers, and resync and check refuse, when the library is unreachable, instead of re-downloading everything. `just deploy-<svc> <host> [--production]` takes a required host (no default; production, `mdma-johlyroger.local`, alias `pi`, needs `--production` after it) and never hangs on a host-key prompt.

Provisioned nodes now run socklog as the syslog daemon; logs go under `/var/log/socklog/`. avahi-daemon is enabled on upgrade, which fixes mDNS discovery on nodes where it was missing.

ADR-012 is accepted, ADR-013 is new, and ADR-014 (merge by fold) is proposed.

**Upgrade notes:** BREAKING. The library IPC protocol changed (dedup and archive messages; `blobs_removed` renamed `blobs_archived`). Library, gateway, console and CLI must be upgraded together: upgrade all mdma-* packages together, by name. See CHANGELOG.md.

---

## What's new in 0.35.0

### New `audio_hash` component (not yet active)

A new `audio_hash` component computes an AudioHash: a tag-independent identity hash over container-defined byte ranges (FLAC audio frames; MP3 frames including Xing/LAME; WAV `fmt ` plus `data`; MP4/M4A `mdat`). Trailing APEv2, Lyrics3v2, ID3v2-footer and ID3v1 tags are stripped, strongest signature first. It never decodes, never panics on malformed input, and is versioned as `audio-sha256-v1:<hex>`. A validated `AudioHash` newtype and a `MusicValue::AudioHash` fact variant come with it. ADR-010 is accepted with the exact frozen v1 definition (refs #55).

Ingest does not compute or write AudioHash yet, and there is no backfill; both come in a later release. No user-visible behaviour change.

**Upgrade notes:** `MusicValue` gained a variant. Per ADR-004, redeploy all services that embed the protocol together (gateway, library, console): upgrade all mdma-* packages together, by name.

**Known issues:** #81, #84, #85, #86 and #87 carry over from 0.34.0. See CHANGELOG.md.

---

## What's new in 0.34.0

### Library: read-your-writes projection

Every library write now reaches the in-memory index through one `catch_up` path (read stream, apply, advance cursor, under a lock), shared with the fact subscriber. This fixes facts being applied twice after ingest, which left duplicate memory cues and styles in memory until restart and could leak into a rekordbox export taken in that window. It also fixes counter drift. `WriteFact`, `RetractFact` and bookmarks now show up immediately.

Also fixed: back-to-back track replaces no longer lose `Replaces` ancestry (#44); replaced or retracted hashes no longer reappear as empty entries after replay (a track exists only while it has live facts); a lock-order inversion in the ingest dedup path (deadlock); and retracting one source's facts now keeps values another source still asserts.

Play-event-only phantom entries written under short or empty hashes by older playback (#86) are no longer listed as tracks. On prod data the track count goes from 983 to 870. Removing the empty-key phantom also makes playlist lazy repair work again; before, every playlist line counted as live.

ADR-011 is new and ADR-004 is amended.

**Upgrade notes:** No protocol change; only mdma-library behaviour changes. Upgrade all mdma-* packages together, by name. Expect `tracks_indexed` / the library track count to drop by the number of phantom entries.

**Known issues:** #81, #84, #85 and #86 carry over from 0.33.0; new #87 (library projection follow-ups: retract scan cost, cover cache not refreshed while running). See CHANGELOG.md.

---

## What's new in 0.33.0

### Bandcamp playlist import runs on the node

`mdma source bandcamp import-playlist <slug|url>` now starts a background job in mdma-bandcamp. It fetches the playlist and matches it against the library. If owned tracks are missing, it runs a full collection sync and waits for the downloads, then re-matches and writes the playlist once. It never writes an empty playlist, and it replaces an existing one. The CLI polls for progress.

`--no-wait` returns right after starting the job; `mdma source bandcamp import-status` shows the job's progress and result. `--dry-run` reports matches and writes nothing. Paused or timed-out downloads are reported in the result. If an import is already running, a new one is refused ("Import NOT started", exit 1).

Playlist matching and writing now live in a shared `playlist_import` component, which the rekordbox import uses too.

### Bandcamp sync fixes

Dedup no longer holds the download queue lock during library calls, so status polls don't stall. Items already queued or downloading are not queued twice, by sync, import or resync. Cancelling a queued item ends any wait on it.

### rekordbox export path length

New export paths are capped at 250 bytes of the encoded rekordbox Location, measured in NFD the way macOS stores names; rekordbox on macOS rejects paths of about 256 bytes and halts the whole import. Long names are shortened title first, then album, then artist, each with a stable `~hash` suffix. Paths already in the existing `rekordbox.xml` are kept, so rekordbox keeps their cues; `--replace` skips this.

**Upgrade notes:** `SourceRequest`/`SourceResponse` gained import variants, so mdma-gateway, mdma-bandcamp and the CLI must all be 0.33.0. Upgrade the mdma-* packages by name, never a bare `xbps-install -Su`, which would pull in the rpi-kernel on unmigrated units.

**Known issues:** `mdma source bandcamp sync` still times out client-side, though the sync continues on the node (#81); the gateway serialises requests (#84); rekordbox import treats artist+title matches with different durations as matched (#85); playback writes play events under short hashes (#86). See CHANGELOG.md.

---

## What's new in 0.32.0

### Bandcamp playlist import

`mdma source bandcamp playlists` lists your Bandcamp fan playlists, private ones included. `mdma source bandcamp import-playlist <slug-or-url> [--name N] [--dry-run]` imports one into an MDMA playlist in the same order, matching tracks against the library by artist, title and duration.

It prints a per-track report: `✓` matched, `?` ambiguous or duration differs (not written), `✗` not in library. It warns if fewer tracks were fetched than the playlist has, and aborts without writing if a library lookup fails. Re-running replaces the playlist, including manual edits. The Bandcamp service fetches through the Pi's stored cookies and accepts only https bandcamp.com URLs.

The source protocol gains `ListPlaylists` and `GetPlaylist` requests and an `Unsupported` error. mdma-bandcamp now answers unparseable requests with an error instead of stalling the gateway. The rekordbox and Bandcamp imports share playlist writing, which only replaces on "already exists" and no longer silently drops tracks on a lookup failure.

**Upgrade notes:** mdma-gateway, mdma-bandcamp and the CLI must all be 0.32.0; older gateways reject the new requests. The `mdma source bandcamp` commands use a 30 s CLI timeout but the gateway caps source requests at 10 s and is blocked while one runs, so don't run imports or syncs during playback (#81). Units provisioned before 0.26.1 that haven't run migrate-bootfs: name the mdma-* packages explicitly, never a bare `xbps-install -Su`.

**Known issues:** long source operations block the gateway (#81); avahi renames the node to `-2` when ethernet and wifi share a subnet (#80); wifi association delays after boot (#79); Argon NEO 5 + wifi NVMe instability (#74, #69). See CHANGELOG.md.

---

## Unreleased

### System log capture with socklog (#89)

wpa_supplicant, dhcpcd and avahi-daemon log through `vlogger` to `/dev/log`. There was no syslog daemon, so those logs were lost. Nodes now run `socklog-unix` (package `socklog-void`), which writes rotated logs per facility under `/var/log/socklog/`. Daemon-facility messages from those three services are in `/var/log/socklog/daemon/current`; for a wifi dropout, `grep -E 'wpa_supplicant|dhcpcd' /var/log/socklog/daemon/current`. Kernel messages stay in `/var/log/mdma-klog`.

New installs enable it during provisioning; existing nodes get it (and avahi-daemon, #80) on the mdma-admin upgrade. To disable permanently: `touch /etc/sv/socklog-unix/down`.

---

## What's new in 0.31.0

### Clean power-button shutdown and persistent kernel log (#77)

A short press on the Pi 5 power button now shuts the node down cleanly. mdma-admin depends on acpid and Void's stock handler runs `shutdown -P now`, so runit stops the services in order, a wtmp shutdown record is written, and the next boot needs no filesystem recovery. Verified on stage hardware. A long press is still a hard power cut by the PMIC; avoid it.

The new `mdma-klog` service writes the kernel log to `/var/log/mdma-klog` (svlogd rotation, about 20 MB cap) and replays the ring buffer once per boot, so the previous boot's kernel messages survive a reboot or power cut. After a hard cut the last seconds may be missing, and an NVMe dropout cannot write its own errors to the NVMe.

New installs enable both during provisioning; existing nodes get them on the mdma-admin upgrade. The beacon SD also gets acpid. To disable either permanently: `touch /etc/sv/<svc>/down` (upgrades re-link a removed `/var/service` link). See CHANGELOG.md.

---

## What's new in 0.30.0

### The CLI finds nodes on its own (#73)

Nodes announce `_mdma._tcp` over mDNS and the gateway answers a new Identify request, so `MDMA_NODE` is no longer required. The CLI resolves its target in order: `--node` then `MDMA_NODE`, local IPC on the Pi, the remembered node (verified by Identify), then discovery or an interactive pick. mDNS results are only candidates; every address is confirmed by Identify before it is used or remembered, so a swapped Pi on the same IP is never silently targeted.

New commands: `mdma node list`, `select`, `forget` and `show`. The choice is cached at `~/.config/mdma/node.json` on Linux (under Application Support on macOS, where first use shows a Local Network permission prompt).

Gateways at 0.29.0 or older answer Identify as "unsupported" and are not remembered through discovery; use `--node` until they are updated. The TUI resolves its node the same way as the CLI (including the saved `mdma node select` choice and the interactive pick, shown before the TUI starts); dj-workspace still uses only `MDMA_NODE`.

### Packaging fix (#75)

Packages are now assembled from `void-packages/srcpkgs`. The 0.29.0 beacon package lacked the `beacon-wifi` service and its dependencies, so the wifi fallback could not start; 0.30.0 ships them (beacon SD cards on 0.29.0 should self-update). The gateway now depends on avahi and withdraws its mDNS announcement on uninstall. CI verifies every built package against its declaration. See CHANGELOG.md.

---

## What's new in 0.29.0

### The beacon reuses the installed system's wifi (#72)

With no ethernet, the beacon now borrows the wifi of the installed system, so service mode, recovery and reinstall work on wifi-only units without a cable. It mounts the root partition read-only, never touches `/music`, and never touches the NVMe at all when ethernet is linked. The wifi config is copied verbatim into tmpfs, so a 5 GHz `freq_list` pin survives, and credentials never land on the SD card. The UI shows the network source and warns about provisioning over wifi (#69).

Reinstall, Wipe all, and Preserve with a reformatted root keep the current wifi settings when the wifi fields are left blank on such a beacon. To provision without wifi, boot the beacon with ethernet attached.

The beacon package now depends on wpa_supplicant, dhcpcd, iw and wireless-regdb, and ships a `beacon-wifi` service (log in `/var/log/beacon-wifi`).

Existing beacon SD cards: self-update installs the dependencies and enables `beacon-wifi`. Older images may lack the Pi 5 wifi firmware (from `rpi-firmware`). If `/usr/lib/firmware/brcm/brcmfmac43455-sdio.raspberrypi,5-model-b.bin` is missing, install `rpi-firmware` or flash a new image. See CHANGELOG.md.

---

## What's new in 0.28.2

### mdma-bandcamp no longer crash-loops without cookies (#70)

Without a valid `/etc/mdma/bandcamp-cookies.json`, mdma-bandcamp used to exit and be restarted by runit every second (two log lines a second, constant NVMe writes). It now stays up "not configured" and reports "Bandcamp not configured: upload cookies via the web console". It picks up cookies after the console upload, which restarts the service.

### Correction to 0.28.1 (#69)

PCIe Gen1 only delayed the NVMe dropout on 2.4 GHz wifi (about 25 minutes instead of about 1 minute). With wifi limited to 5 GHz (`freq_list` in `wpa_supplicant.conf`), the unit has stayed stable for over an hour so far. The Gen1 setting stays; on affected hardware prefer 5 GHz or ethernet. Investigation continues in #69. See CHANGELOG.md.

---

## What's new in 0.28.1

### NVMe dropout root cause found (#69)

In an Argon NEO 5 M.2 case the NVMe dropped off PCIe within a minute of boot whenever the Pi's wifi radio was active (2.4 GHz interfering with the PCIe Gen2 link on the case's ribbon). Ruled out: power supply, kernel version (6.12.87 vs 6.12.95), /boot consistency, and the 0.28.0 APST/ASPM params. Provisioning now always writes `dtparam=pciex1_gen=1` into the boot partition's `config.txt` (PCIe Gen1, about 250 MB/s, ample for audio). It is section-aware (top level / `[all]`) and idempotent. The 0.28.0 cmdline params stay as a defensive measure.

**Correction:** 0.28.0 claimed APST/ASPM fixed the dropout. They did not; PCIe Gen1 does.

### Safer boot config writes

`cmdline.txt` and `config.txt` are now written atomically (temp file, fsync, rename); previously a power loss during the `cmdline.txt` rewrite could leave it empty and the node unbootable. A missing `config.txt` on the target is now a provisioning error instead of being silently created.

**Upgrade note:** already-provisioned nodes do not get the setting automatically. Append `dtparam=pciex1_gen=1` under an `[all]` section at the end of `/boot/config.txt` and reboot; verify with `cat /sys/bus/pci/devices/0001:01:00.0/current_link_speed` (expect `2.5 GT/s PCIe`). Or reprovision with "Keep existing system and data". `config.txt` is a conf_file, so package updates keep your edit and write new defaults to `config.txt.new-*`. Metal cases with the NVMe on a ribbon near the wifi antenna (e.g. Argon NEO 5) are susceptible; ethernet-only units were not affected.

**Known issues:** no DNS fallback in the beacon / startup clock-sync wait ineffective (#68); mdma-bandcamp crash-loops without a cookie file (#70); update page may hang at "Update started" (#67); wifi SSID is free text, so typos go unnoticed (#71). See CHANGELOG.md.

---

## What's new in 0.28.0

### NVMe dropout fixed (#69)

With kernel 6.12.95 the NVMe controller dropped off PCIe about 65 seconds after boot, hanging all disk I/O and SSH. Provisioning now writes `nvme_core.default_ps_max_latency_us=0 pcie_aspm=off pcie_port_pm=off` into `cmdline.txt`, idempotently (reprovisioning with Preserve does not duplicate; conflicting values are replaced).

### Exclusive existing-data choice

The beacon form's "Reinstall OS" and "Wipe drive" checkboxes are now one radio group (keep existing system and data / reinstall OS / wipe drive), posted as a single `existing_data` field. Previously wipe silently won when both were ticked. Wipe still needs the typed confirmation word and drive fingerprint.

**Upgrade note:** already-provisioned nodes do not get the NVMe parameters automatically. Append ` nvme_core.default_ps_max_latency_us=0 pcie_aspm=off pcie_port_pm=off` to the single line in `/boot/cmdline.txt` and reboot, or reprovision with "Keep existing system and data". Update the beacon via its UI to get the new form.

**Known issues:** no DNS fallback in the beacon when the router's resolver does not answer (#68); mdma-bandcamp crash-loops when no cookie file exists (#70); update page may hang at "Update started" (#67). See CHANGELOG.md.

---

## What's new in 0.27.1

### Beacon self-update fixed (#66)

Self-update never worked. The beacon package depended on `avahi-daemon` (a service name, not a Void package; the package is `avahi`), and SD images never configured the MDMA package repo. The package now depends on `avahi` and ships `/etc/xbps.d/10-mdma.conf`; the image build refuses to produce an image without it. The update check also no longer reports "Already at latest version" when it actually failed. Known issue: the update page may stay on "Update started" when there is nothing to update or the update fails (#67).

**Upgrade note:** beacons from an image built before 0.27.1 need the repo configured once, as root on the beacon:

```
echo 'repository=https://johlrogge.github.io/modular-digital-music-array/aarch64' > /etc/xbps.d/10-mdma.conf
xbps-install -S
xbps-install -u beacon
```

Or flash a fresh 0.27.1 image. See CHANGELOG.md.

---

## What's new in 0.27.0

### Optional wifi at provisioning (#41)

The beacon form takes an optional SSID, passphrase and (required) country code. The provisioned Pi prefers ethernet when plugged in and falls back to wifi, via dhcpcd route metrics. wpa_supplicant runs from the stock runit service on wlan0. The passphrase never reaches the Pi: the beacon derives the WPA PSK and writes only that, to a 0600 file. It is redacted from all logs and never echoed back into a page. The plan summary says whether existing wifi is kept or removed. If wifi fails, plug in ethernet and reprovision. See ADR-008.

New components: `private_file` (atomic credential-file writer, now used for the console cookie file) and `wifi_config` (validated types, PSK derivation, wpa_supplicant config).

**Limitations:** no WPA3-only (SAE) networks; one network only; changing wifi needs reprovisioning; `<host>.local` may resolve to two addresses while ethernet and wifi are both up.

**Upgrade note:** wifi is set only at provisioning time, so existing installs are unaffected. Blank wifi fields behave exactly like 0.26.1.

---

## What's new in 0.26.1

### Boot partition and safer provisioning

The NVMe boot partition is now mounted at `/boot` (#65), so kernel updates via xbps land where the firmware reads them. Before, a Pi could hang on its next reboot after `xbps-install -Su`. `mdma admin boot-health` checks the boot partition, and `mdma-admin` refuses to reboot into a kernel without matching modules (`--force` overrides).

Provisioning no longer destroys data by accident: an existing partition table is never rewritten, failed reads abort, and data partitions are formatted only when created in that run. Force-wipe is replaced by "Reinstall OS" (boot/root/var only) and a deliberate "Wipe drive" that requires typing WIPE. The beacon gains a "Boot order" page (#63) for SD-first rescue or NVMe-first normal boot.

### Fixes

- `/etc/mdma` is writable by the `mdma` group; the Bandcamp cookie file is 0600 (#38).
- SD image `config.txt` no longer accumulates duplicate initramfs lines (#64).
- New ADR-006 and ADR-007; ADR-002 amended.

**Upgrade note:** on units provisioned before 0.26.1, do not run `xbps-install -Su` until `migrate-bootfs` has run. Install the new `mdma-admin` first, then run `/usr/libexec/mdma/migrate-bootfs` (dry-run by default, `--apply` to change, resumable, never touches `/music`).

---

## What's new in 0.26.0

### Gapless playback

The next queued track is preloaded and the mixer switches to it sample-accurately when the current track ends (0-sample gap/overlap verified on hardware). MP3/AAC encoder delay and padding are trimmed so lossy joins are gapless too. If the sample rate changes between tracks (e.g. 44.1 to 48 kHz), the current track plays out fully and the output is reopened (~90 ms gap, no cut tail). Skip reuses the preloaded track (~10 ms to start).

### Playback engine

Pause/resume is immediate and resumes at the exact sample. Volume is applied at the output so changes are heard immediately (engine side only; CLI/playback control for volume and seek is not yet exposed, see #60). Now-playing and position follow what is actually heard (previously ~4 s ahead).

### Fixes and housekeeping

- PipeWire output data race between the RT callback and control thread fixed (#58); it could crash on skip/stop.
- Old-track audio no longer leaks into the next track on skip.
- `mdma-audio` and `mdma-playback` no longer exit on unknown or unparseable commands.
- Stream source protocol gains `Preload`/`ClearPreload` commands and a `preloaded` status field.
- Quieter logs: polls and per-track lifecycle at debug level.

**Upgrade note:** deploy `mdma-audio` before `mdma-playback` (the new `mdma-playback` sends `Preload`, which 0.25.x `mdma-audio` cannot parse). `xbps-install -Su` upgrades both together.

---

## What's new in 0.25.0

### Rekordbox round-trip data contract

`rekordbox_xml` now parses and writes `<TEMPO>` grid anchors and `<POSITION_MARK>` cues. A new `rekordbox_roundtrip` component maps these to typed MDMA facts (`BeatGrid`, `MemoryCue`). `mdma rekordbox import --enrich` reads a Rekordbox XML file and lands those facts in the library. `mdma rekordbox export` writes memory cues back. MDMA never writes `<TEMPO>` back — Rekordbox stays beat-grid master.

### New MusicValue fact variants

`music_facts::MusicValue` gains four new variants: `BeatGrid` (grid anchor from Rekordbox), `MemoryCue` (named cue point), `Role` (`TrackRole` enum — e.g. `banger`, `warmup`, `transition`), and `Energy` (integer 1–10).

### Role and energy are searchable and hand-taggable

```bash
mdma search --role banger --bpm "128+-3" --key "8A+-1"
mdma fact set sha256:<hash> role banger
mdma fact set sha256:<hash> energy 9
```

### dj-workspace — Bevy GUI app

New laptop-only Bevy/egui application (`dj-workspace`). Not packaged for the Pi. Connects to any MDMA node via the gateway:

```bash
dj-workspace --node mdma-909.local
```

Features a playlist browser and a candidate finder with BPM, Key, Role, and Energy filters and sortable results. Built on the new `bevy-app` base.

---

## What's new in 0.24.0

`mdma library track replace` is now a **hard replace**: the old track's facts are fully retracted and the old hash stops resolving entirely — it disappears from search and list results, not just hidden. The new track records a `Replaces` provenance link. Playlists referencing the old hash are rewritten immediately; any that still point at it self-heal on read by following the replacement chain (multi-step chains are followed automatically).

`mdma library track orphans` now lists blobs on disk with no live track reference: hard-replace leftovers appear with reason `no live facts`, alongside soft-deleted tracks (reason `deleted`). The command is read-only — a GC candidate list only.

`mdma library track delete` / `restore` are unchanged (soft, reversible).

---

## What's new in 0.23.0

Track lifecycle: `mdma library track replace` swaps in a better-quality version of a track and rewrites every playlist that references the old one in place. `mdma library track delete`/`restore` give you soft-delete with full recovery, and `mdma library track orphans` surfaces hidden tracks for future garbage collection. CDJ-safe exports: `mdma rekordbox export` now downsamples sources above 48 kHz via soxr so Pioneer CDJs never reject the output as illegal format.

### Earlier in 0.22.1

Packaging hotfix: runtime dependencies are now correctly embedded in all built `.xbps` packages. Fresh provisions no longer require a manual `xbps-install -y ffmpeg` to get rekordbox AIFF export working.

### Earlier in 0.22.0

Service mode gives you a button on the web console (and `mdma admin service-mode enable`) to flip the Pi's EEPROM `BOOT_ORDER` to SD-first, so the next reboot drops straight onto the beacon SD for reprovisioning — no SSH, no physical hardware removal required. After provisioning completes, the beacon auto-reverts `BOOT_ORDER` to NVMe-first. A new root-owned `mdma-admin` service owns all system-level operations; its IPC socket is `0660 root:mdma` so only the gateway can dispatch privileged commands.

### Earlier in 0.21.0

Pi 5 NVMe boot is now reliable out of the box: the provisioner sets the correct GPT partition type GUID (Microsoft Basic Data) and writes `PCIE_PROBE=1` to EEPROM — without both, fresh Pi 5 units ignore the NVMe slot entirely. The beacon form also gains an always-available "Force Wipe and Re-provision" button (hostname-typing confirmation required) so destructive reprovisioning no longer requires hitting an error state first.

### Earlier in 0.20.2

Hotfix for `mdma rekordbox export`. Tracks that were present in `<COLLECTION>` were sometimes missing from `<PLAYLIST>` entries, and re-running export accumulated duplicate `<COLLECTION>` entries for tracks already written. Both symptoms were caused by a case mismatch in `file://` URI comparison; URIs are now normalised before lookup.

### Earlier in 0.20.0

`mdma rekordbox export` — export the library (or a piped set of tracks) as a `rekordbox.xml` file for direct Rekordbox import. Tracks are transcoded to AIFF and arranged in an artist/album directory tree. Playlist structure is preserved. Subsequent runs update the XML in-place without re-transcoding existing tracks.

### Earlier in 0.18.0

`mdma fact add` and `mdma fact retract` — edit track metadata directly from the CLI without re-importing or running a rekordbox sync. Covers 20 user-facing fields; built on the `FactsAsserted`/`FactsRetracted` protocol split from 0.17.0.

### Earlier in 0.17.0

**Breaking change** — `AcidEvent::FactsWritten` is replaced by `FactsAsserted` and `FactsRetracted`. External subscribers must update to the `acid/` prefix and match both new event variants. Also fixes a latent cursor-drift bug where the ACID cursor never advanced on `RetractOk`.

### Earlier in 0.16.7

The upload dialog's file picker now includes `.m4a`. The 0.16.6 server-side M4A ingest support was gated by a missing `accept=` entry — phones and desktop browsers hid M4A files in the chooser. The misleading `.aif`/`.aiff` entries (export-only) are also removed.

### Earlier in 0.16.6

M4A files (MPEG-4 audio — AAC or ALAC) are now ingestible alongside FLAC, MP3, and WAV. DRM-protected files surface as decode errors; filename-derived metadata fallback applies as with WAV.

### Earlier in 0.16.5

WAV files are now ingestible. When no embedded tags are present, title and artist are derived from the filename stem using a `" - "` split; a later manual edit overrides the derived facts naturally.

### Earlier in 0.16.4

Hotfix — systematic audit of all runit run scripts (#85) found the same root-owned-directory pattern from the 0.16.1–0.16.3 hotfixes in three more services; `mdma-acid`, `mdma-bandcamp`, and `mdma-library` now all `chown` their working directories to `mdma:mdma` before dropping privileges.

### Earlier in 0.16.3

Hotfix — 0.16.2 added `/music/cover-art` to the `chown` line in the `mdma-library` runit run script but missed the matching `mkdir -p`, so the directory was never created and the chown silently no-op'd; 0.16.3 adds the missing `mkdir -p` entry.

### Earlier in 0.16.2

Hotfix — cover-art directory creation failed after service restart with the same root-ownership issue that affected `/music/inbox` in 0.16.1. `/music/cover-art` is now included in the `chown mdma:mdma` line in the `mdma-library` runit run script.

### Earlier in 0.16.1

Hotfix — bandcamp sync failed after service restart due to `/music/inbox` and `/music/blobs` being left owned by `root` on each `mdma-library` startup. The runit run script now chowns those directories to `mdma:mdma` before dropping privileges.

### Earlier in 0.16.0

Minor release — ACID is now the sole reader and writer for all library facts.

### Library — ACID sole source of truth (#71)

All library fact reads and writes now go through ACID over IPC. Previously, the library read `facts.jsonl` directly from disk in five places and wrote retractions directly in two more. Those bypasses are gone.

New ACID protocol operations added to support the migration: `RetractFacts`, `ReadEntity`, `RetractOk`, and `EntityFacts`. `IndexedTrackInfo` gained an `item_id` field. A new `event_cursor` enables incremental `TrackStarted`/`TrackStopped` reads so services can ask for facts since a known position rather than replaying the full stream.

ADR-001 (`docs/adr/001-acid-sole-writer-of-facts-jsonl.md`) is now **Accepted**.

### Packaging

INSTALL scripts for all 8 services now create `/var/log/<svc>` at install time. This was previously missing for `mdma-audio` and `mdma-acid`.

### Earlier in this series (0.15.4 – 0.15.5)

- Library bootstraps fully from ACID on startup; no file fallback; fails loud if ACID is unreachable.
- Cursor-on-disk removed — no more silent restart drift.
- ACID logs its active backend at startup.
- `replay_from_file` added to the in-memory ACID backend for dev/test seeding.
- Production profile wired into CI.

---

## What's new in 0.14.0

### Console

- **Queue playlists** — send a whole playlist to the queue directly from the web console.
- **Reorder queue** — move entries up/down with ↑/↓ buttons.

### CLI

- **`--not` with stdin excludes** — pipe track IDs into `mdma search --not` to exclude them from results.
- **`--played never`** — filter for tracks that have never been played.
- **Sort by `start`/`stop`** — `mdma sort start` and `mdma sort stop` order by last-started / last-stopped timestamps.

### Library

- `TrackInfo` now exposes `last_started` and `last_stopped` fields.

---

## What's new in 0.13.0

### Search and filters

- **Field-aware search grammar** in SearchPane: `:artist 'bonobo'`, `:bpm 120`, `:title 'foo bar'`, `:added -7`, etc. Bare words search `any_text` (title/artist/album/label/genre).
- **Live search** — results update on every keystroke.
- `s` and `/` filter the current list live (pane display-string match). `,` clears selection.
- Genre counts show real track numbers.
- `:history [days]` opens a SearchPane preset with `:started '-N..~'`. Default 7 days.
- CLI: `mdma search --added -7` now accepts hyphen-prefixed date expressions.

### Multi-pane tabs (nnn-style)

- **5 tab slots per side.** Keys `1`–`5` = left side; `6`–`9`, `0` = right side.
- Pressing a key for an empty slot clones the currently-focused pane into it.
- No explicit close — tabs overwrite by navigation or by being cloned into.
- Tab bar with LRU-priority shrinking of inactive titles.

### DJ-workflow shortcuts

| Key | Action |
|-----|--------|
| `A` | Add currently-playing track to focused playlist or queue |
| `P` | Play selected track(s) immediately (queue_next + skip, queue preserved) |
| `x` / `X` | Select for cut |
| `d` | Cut selection to clipboard |
| `p` | Paste after cursor |
| `Shift+J` / `Shift+K` | Move selected block up/down (Kakoune/Helix semantics) |
| `u` | Undo last mutation on the active pane (playlist-only in v1) |

### UX fixes

- Panes with text input capture all keys until `Esc` — no more `a`/`s`/`P` hijacking during search typing.
- Palette no longer eats `h`/`l` in `:help` etc.
- Album drill-down default sort: disc asc, track asc.
- Inbox scanner ignores macOS AppleDouble sidecar files (`._*`).

### Playback engine

- MP3 decoder no longer strips zero-padding from decoded segments — fixes scratchy/roboty MP3 playback.
- Decoder moved from tokio task to `std::thread` to avoid IPC contention.
- Mixer no longer busy-spins on a full output ring.
- Mixer no longer silence-pads when the track buffer briefly underruns.
- Output uses the source's **native sample rate** — 44.1 kHz MP3 is no longer resampled to 192 kHz unnecessarily.
- Flush on track change — skip latency ~50 ms instead of seconds.
- `allowed-rates` PipeWire config added so the graph can switch rate natively.

### Library

- `mdma-library` creates `playlists/` on startup and before each write — fresh installs can reorder playlists immediately.
- Retract-aware fact fold.

### Bandcamp

- `mdma source <source> check-item <id>` and `mdma source <source> check-updates [--apply]` — on-demand stale-item detection via track-count comparison.
- `mdma source <source> resync <id>` — force-resync for manual override.

---

## What's new in 0.11.0

- **Polylith workspace migration** — root `Cargo.toml` is now a stub. All builds go through `cargo polylith cargo --profile <profile> <cmd>`. Dev builds use the `dev` profile; production (mdma-acid) uses the `production` profile.
- **Bookmarks** — `mdma bookmark [<hash>] [--scope <set-name>]` bookmarks the currently playing track (or a specific track by hash). `mdma bookmarks` lists all bookmarked tracks. Bookmarks are stored as `Bookmarked` facts in the ACID store with `FactOrigin::User` provenance.
- **TUI bookmark keybinding** — in Playback mode, pressing `b` bookmarks the currently playing track immediately.
- **`FactOrigin::User`** — new variant in `music_facts::FactOrigin` for facts initiated directly by the user (e.g. bookmarks), distinct from ingestion-time origins.

---

## What's new in 0.9.0

- **mdma-tui** (v0.3.0) — intelligent column compression in track lists. BPM and key columns are dropped first when horizontal space is tight, then duration, then artist. The artist/title separator ` — ` is hidden when the artist column is not shown. Artist compresses before title so the title remains visible as long as possible.

---

## What's new in 0.8.1

- **playback_engine** (v0.8.1) — removed multi-deck abstraction. The engine now manages a single `Option<Track>` directly, with no phantom type parameters or deck-indexed state. Atomic orderings corrected for aarch64: `SeqCst` replaced with `Acquire`/`Release` pairs throughout.
- **mdma-audio** (v0.1.1) — updated to match the simplified `PlaybackEngine` API. No behaviour change; single-track model was already the effective usage.

---

## What's new in 0.8.0

- **mdma-tui** (v0.2.0) — terminal UI client. Dual-pane layout (browser/queue by default). Modal keybindings: Normal mode for navigation, Playback mode (`p`) for transport controls. Command palette (`:` prefix) for play/pause/stop/next/clear/shuffle/quit and pane switching. `q` appends the selection to the queue; `Q` inserts it next. `?` opens a help overlay. Live queue sync: subscribes to the event bus and refreshes queue panes automatically on `QueueChanged`.
- **mdma-playback** (v0.6.0) — `Play`/`PlayQueue` now resumes a paused track instead of popping the next queue entry, matching expected toggle behaviour.
- **nng-transport** — all client sockets now apply a 5-second send/receive timeout. Connections to an unreachable Pi no longer hang indefinitely.

---

## What's new in 0.7.0

- **mdma-audio** (v0.1.0) — new service that wraps PlaybackEngine and speaks `stream_source_protocol` over NNG Rep0 at `ipc:///run/mdma/streams/audio.sock`. Resolves content hashes to file paths via the library IPC.
- **mdma-playback** (v0.5.0) — now a pure queue manager. No longer has a direct PlaybackEngine dependency. Drives `mdma-audio` (and future sources) via `StreamClient`. Queue entries carry `source: String` (default `"audio"`) instead of a file path. Queue persists to `/metadata/queue.json`.
- **stream_source_protocol** (v0.1.0) — new component defining the `StreamCommand`/`StreamResponse`/`StreamTrackInfo`/`StreamPlaybackState` types used between playback and source services.
- **Bug fixes** — playback errors now propagate correctly; `RUST_LOG=info` added to all service run scripts for visible logging.

---

## What's new in 0.6.2

- **Date expression fix** — single-component date expressions (e.g. `15`) are now interpreted as day, not year, matching the positional spec (most-significant to least-significant: year/month/day; specify only the least-significant components you care about). `15` means the 15th of the current month; `3/15` means March 15th of the current year.
- **CLI `--added` help text** — the help string for `--added` now correctly describes date expression syntax and the positional component order.

---

## What's new in 0.6.1

- **Package build fix** — package scripts now handle `version.workspace = true` correctly; all 5 service packages build and publish successfully.
- **Independent base versioning** — each base now carries its own version in its `Cargo.toml`. mdma-gateway, mdma-bandcamp, and mdma-acid are at 0.6.0. mdma-library 0.4.0, mdma-console 0.4.0, mdma-playback 0.4.0, mdma-cli 0.5.1.

---

## What's new in 0.6.0

- **Album Order** — CLI and console album views now sort by DiscNumber then TrackNumber, so albums appear in the correct playing order.
- **AddedAt Tracking** — Every track records when it was added to the library. Query with `--added` in the CLI and sort by added date.
- **Album Art Cache** — Album-level cover art fallback: when a track has no embedded art, MDMA serves the album's cached cover instead.
- **Date Expressions** — New `date_expression` crate with a concise relative date syntax. Use `~` for today, `^` for start-of-period, `$` for end-of-period, `+/-N` for offsets, and `/`-separated components for arbitrary dates. Integrated into all date-based queries including `--added`.
- **CI** — git-hooks input added to devenv.yaml; hook pipeline now runs in CI.
