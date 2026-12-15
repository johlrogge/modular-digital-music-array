# ADR-066: Probable matches on stick import

## Status

Proposed, 2026-12-15 (Joakim's design of the stick import speed; tolerances chosen in review).

- **Amends:** ADR-057 (rekordbox stick import): its identify reads no file that is probably a library track. See ADR-057's amendment of 2026-12-15.
- **Builds on:** ADR-047 (the metadata ladder), ADR-057 (the identity ladder and buckets).

## Context

- A rekordbox stick is mostly the person's library again: the same files, or MDMA's own exports of them. Measured on prod, a stick of 296 selected tracks spent about 75 minutes reading and hashing every file, at 4.5–8 MB/s.
- The metadata ladder (ADR-047) already finds, for most tracks, the one library track they are. What it cannot tell is whether the stick file is that track's audio or another encoding of it: a radio edit, a different master, a lossy copy.
- The size of a file is free: a stat. What a library track's audio would weigh in the stick file's format is known from facts the library already keeps (length, sample rate, channels, bit depth, bitrate, file size).

## Decision

### 1. A probable track is applied and never read

A stick track is `Bucket::Probable` when both of these hold:

- **The metadata names exactly one library track by more than artist and title.** `MatchResult::Definitive`, with any confidence but `ArtistTitleOnly`: a duration agrees, or an ISRC.
- **The file weighs what that track's audio would in the file's format** (`ladder::probably_the_same`, below).

Its facts are applied to that library track, like `SameTrack`. Nothing of it is read, hashed or copied. The plan keeps calling it "same track", its estimate.

### 2. What a file is expected to weigh, and how far off it may be

| Stick format | Expected | Compared | Tolerance |
|---|---|---|---|
| AIFF, WAV | frames × channels × bytes per sample + header (54 / 44 bytes), from the library's length, sample rate, channels and bit depth | the whole file | 1 MiB + 1 %, either way |
| FLAC | the library's own file (`FileSize`) | the whole file | 1 MiB + 1 %, either way |
| MP3, M4A | the library's bitrate × its length / 8, **only when the library's own file is of the same format** (its blob's extension) | the audio, tags taken off (`rekordbox_import::tag_size`) | min(64 KiB, 0.5 %), either way |

- **PCM and FLAC:** 1 MiB + 1 % covers what rekordbox or an export adds to a whole file, an ID3 chunk with artwork above all. A 24-bit file of a 16-bit track weighs half as much again, and is read.
- **Lossy, tags taken off first.** The ID3v2 header and the ID3v1/`TAG+` and APEv2 tails of an MP3; the `mdat` boxes of an M4A. That takes a few small reads of headers, never of audio. Artwork then counts for nothing, so the tolerance can be tight:
  - a 128 and a 160 kbit/s encoding of the same length are 25 % apart;
  - a VBR file whose average differs is read, never guessed.
  - min(64 KiB, 0.5 %) was chosen over min(1 MiB, 2 %), which would let a slightly different encode through.
- **Same format for lossy.** A bitrate says nothing across codecs: a 160 kbit/s AAC and a 160 kbit/s MP3 of the same length weigh alike. A stick MP3 is probable only against an MP3 in the library, an M4A only against an M4A.
- **Unknown is never probable.** No bit depth, channels, length, bitrate, file size or library format, or tags that cannot be told from the audio (a header that is not what it says, a Lyrics3 tag): the file is read.

### 3. The risk is accepted, and there is a way out

- **The wrong skip.** A different encode of the same track can be taken for the library's: same format, same bitrate, same length within the tolerance, and the metadata naming that track. Its facts (BPM, key, grid, cues, energy, metadata) are then applied to the library's track, and its audio is not brought in. That is what a stick of the person's own exports looks like, and the facts are rekordbox's analysis of the same music. The import never deletes, replaces or retags audio, so nothing of the library's own audio is lost.
- **The way out is one choice: check them too.** `Selection::verify_probable`, the review's "Check these too" tick (off by default, offered only by a node that says `takes_verify`) and `mdma rekordbox import --verify`. With it, every probable track is read, hashed and judged like any other. A wrong skip is then found by its hashes: copied when the library lacks it, applied to the track its bytes are when the library has it.

## Consequences

- A stick of the person's own library is identified from the pdb, stats and a few header reads; only tracks with no single definite match, or a size that does not fit, are read.
- `AudioProperties` carries `bit_depth` and `channels` (folded in `library_projection`). A library track without them, or without a bitrate or a known format for lossy files, is never probable, so its stick files are read.
- The plan does not count probable tracks apart: they are in its "same track" estimate.

## Alternatives considered

- **Size alone, against every library blob (the old `size_candidates`).** Two unrelated files of about the same size are common; without the metadata naming the track it proves nothing.
- **Hash a sample of the file (first and last MiB).** That costs a read and a seek on a slow stick for every track, and still cannot match a file the library converted (AIFF to FLAC).
- **A loose lossy tolerance (1 MiB + 2 %).** It would let artwork through without parsing tags, but also a neighbouring bitrate on short tracks.

## Test plan

- `ladder`:
  - expected sizes per format;
  - PCM within and outside 1 MiB + 1 %;
  - a 128k MP3 against a 160k track of the same length is rejected, tagged or not, and a 160k one with 500 kB of artwork is accepted;
  - the lossy cap of 64 KiB;
  - an M4A in the library never makes a stick MP3 probable;
  - a library that cannot tell never makes a file probable.
- `tag_size`:
  - ID3v2 with and without a footer, ID3v1, `TAG+`, APEv2 with and without a header;
  - an ID3v2 version of 0xFF;
  - M4A `mdat` with 32-bit, 64-bit and size-0 boxes;
  - files shorter than their boxes say, and huge sizes.
- Host:
  - a probable file is not read and its facts go to the library track;
  - an artist-and-title match alone is read;
  - a file of another size is read;
  - `verify_probable` reads them.
