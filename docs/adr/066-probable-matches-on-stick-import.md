# ADR-066: Probable matches on stick import

## Status

Proposed, 2026-12-15 (Joakim's design of the stick import speed; tolerances chosen in review).

- **Amends:** ADR-057 (rekordbox stick import): its identify reads no file that is probably a library track. See ADR-057's amendment of 2026-12-15.
- **Builds on:** ADR-047 (the metadata ladder), ADR-057 (the identity ladder and buckets).

## Context

- A rekordbox stick is mostly the person's library again: the same files, or MDMA's own exports of them. Measured on prod, a stick of 296 selected tracks spent about 75 minutes reading and hashing every file, at 4.5–8 MB/s.
- The metadata ladder (ADR-047) already finds, for most tracks, the one library track they are. What it cannot tell is whether the stick file is that track's audio or another encoding of it: a radio edit, a different master, a lossy copy.
- The size of a file is free: a stat. What a library track's audio would weigh in the stick file's format is known from facts the library already keeps (length, channels, bitrate, file size).

## Decision

### 1. A probable track is applied and never read

A stick track is `Bucket::Probable` when both of these hold:

- **The metadata names exactly one library track by more than artist and title.** `MatchResult::Definitive`, with any confidence but `ArtistTitleOnly`: a duration agrees, or an ISRC.
- **The file is what that track's audio would be in the file's format** (`ladder::probably_the_same`, below): the same length and channels for PCM, the same weight for the rest.

Its facts are applied to that library track, like `SameTrack`. Nothing of it is read, hashed or copied. The plan keeps calling it "same track", its estimate.

### 2. What a file is expected to be, and how far off it may be

| Stick format | Expected | Compared | Tolerance |
|---|---|---|---|
| AIFF, WAV | the library's length and channels | the file's own header: frames ÷ its sample rate, and its channels (`COMM`; `fmt ` + `data`) | channels equal; length within 20 ms, either way |
| FLAC | the library's own file (`FileSize`) | the whole file | 1 MiB + 1 %, either way |
| MP3, M4A | the library's bitrate × its length / 8, **only when the library's own file is of the same format** (its blob's extension) | the audio, tags taken off (`rekordbox_import::tag_size`) | min(64 KiB, 0.5 %), either way |

**Amended 2026-12-15 (PCM compared by its header).** The first rule for AIFF and WAV compared the whole file's size with what the library's rate, channels, bit depth and length would weigh. Rekordbox converts the library's FLACs to AIFF, and may change the bit depth or the sample rate and add ID3 chunks with artwork. On prod 110 of 254 known AIFFs missed by size: 81 were 24-bit copies of 16-bit tracks, 29 carried 2–5 MB of artwork. The row above replaces the old one.

- **PCM is compared by what a conversion keeps:** its length and its channels, read from the stick file's own header (`rekordbox_import::pcm_header`: a few KB, never the audio). Bit depth, sample rate and the other chunks are not compared.
- **Unknown is never probable, and says why.** A header that cannot be read (a chunk past the end of the file, no rate or channels, a `data` chunk that runs past the end of the file, as RF64 and streamed WAVs leave it, no block alignment, no `COMM` or `fmt `/`data` among the first 64 chunks), a file that cannot be opened, or a library track without a length or channels: the file is read. Each file that is not probable is logged at debug with its pdb path, its rekordbox track id and the reason (`ladder::Miss`); asked once of a file however many tracks name it.
- **FLAC:** 1 MiB + 1 % covers what rekordbox or an export adds to a whole file, tags with artwork above all.
- **Lossy, tags taken off first.** The ID3v2 header and the ID3v1/`TAG+` and APEv2 tails of an MP3; the `mdat` boxes of an M4A. That takes a few small reads of headers, never of audio. Artwork then counts for nothing, so the tolerance can be tight:
  - a 128 and a 160 kbit/s encoding of the same length are 25 % apart;
  - a VBR file whose average differs is read, never guessed.
  - min(64 KiB, 0.5 %) was chosen over min(1 MiB, 2 %), which would let a slightly different encode through.
- **Same format for lossy.** A bitrate says nothing across codecs: a 160 kbit/s AAC and a 160 kbit/s MP3 of the same length weigh alike. A stick MP3 is probable only against an MP3 in the library, an M4A only against an M4A.
- **Unknown is never probable.** No channels or length (PCM), bitrate or library format (lossy), or file size (FLAC) in the library, or tags that cannot be told from the audio (a header that is not what it says, a Lyrics3 tag): the file is read.

### 3. The risk is accepted, and there is a way out

- **The wrong skip.** A different encode of the same track can be taken for the library's: same format, same bitrate, same length within the tolerance, and the metadata naming that track. Its facts (BPM, key, grid, cues, energy, metadata) are then applied to the library's track, and its audio is not brought in. A different master of a PCM track, of the same length within 20 ms and the same channels, with the same metadata, is likewise taken for the library's (the bit depth and rate are not compared). That is what a stick of the person's own exports looks like, and the facts are rekordbox's analysis of the same music. The import never deletes, replaces or retags audio, so nothing of the library's own audio is lost.
- **The way out is one choice: check them too.** `Selection::verify_probable`, the review's "Check these too" tick (off by default, offered only by a node that says `takes_verify`) and `mdma rekordbox import --verify`. With it, every probable track is read, hashed and judged like any other. A wrong skip is then found by its hashes: copied when the library lacks it, applied to the track its bytes are when the library has it.

## Consequences

- A stick of the person's own library is identified from the pdb, stats and a few header reads; only tracks with no single definite match, or a size or length that does not fit, are read.
- `AudioProperties` carries `channels` (folded in `library_projection`), which PCM files are compared by; bit depth no longer matters. A library track without channels or a length (PCM), without a bitrate or a known format (lossy) or without a file size (FLAC) is never probable, so its stick files are read.
- The plan does not count probable tracks apart: they are in its "same track" estimate.

## Alternatives considered

- **Size alone, against every library blob (the old `size_candidates`).** Two unrelated files of about the same size are common; without the metadata naming the track it proves nothing.
- **Hash a sample of the file (first and last MiB).** That costs a read and a seek on a slow stick for every track, and still cannot match a file the library converted (AIFF to FLAC).
- **A loose lossy tolerance (1 MiB + 2 %).** It would let artwork through without parsing tags, but also a neighbouring bitrate on short tracks.

## Test plan

- `ladder`:
  - PCM: a 24-bit copy of a 16-bit track, 5 MB of artwork and another sample rate are probable; 19 ms apart passes and 21 ms fails; mono against stereo, a library without channels or length, and an unreadable header each miss, with their reason;
  - a FLAC within and outside 1 MiB + 1 %;
  - every `Miss` is produced by its own case: the size and header ones here, the metadata ones (`definitive_entity`) here and in the host;
  - a 128k MP3 against a 160k track of the same length is rejected, tagged or not, and a 160k one with 500 kB of artwork is accepted;
  - the lossy cap of 64 KiB;
  - an M4A in the library never makes a stick MP3 probable;
  - a library that cannot tell never makes a file probable.
- `tag_size`:
  - ID3v2 with and without a footer, ID3v1, `TAG+`, APEv2 with and without a header;
  - an ID3v2 version of 0xFF;
  - M4A `mdat` with 32-bit, 64-bit and size-0 boxes;
  - files shorter than their boxes say, and huge sizes.
- `pcm_header` (bytes in memory): AIFF with `COMM` before and after an `ID3 ` chunk, AIFC `sowt`, an odd chunk with its pad byte, rates 44.1, 48 and 96 kHz, WAV, WAVE_FORMAT_EXTENSIBLE; no answer for a chunk longer than the file, RF64, no channels, no rate, a missing chunk, another form type; the walk stops at 64 chunks.
- Host:
  - a probable file is not read and its facts go to the library track;
  - a 24-bit AIFF with artwork of a 16-bit track is not read and its facts go to the library track;
  - the probable check says, as its own `Miss`, every way a file is not probable: no, weak, ambiguous and artist-and-title-only metadata, an odd format, a library without the track or its facts, a file that will not open, a header that cannot be read;
  - an artist-and-title match alone is read;
  - asking twice about one file asks the library once;
  - an AIFF of another length is read;
  - `verify_probable` reads them.
