---
status: open
needs: [173]
roadmap: recordings
---

# Record directly on the node from an audio interface

Moved from GitHub #177.
Labels: enhancement

Joakim (2026-12-03): record straight to the Pi from a USB class-compliant interface (the mixer's USB out, or the DR-40X in interface mode: USB 1.1, S24_3LE, 48 kHz stereo) instead of recording on the Tascam and importing. Takes land in the take store with the same facts as imported ones (TakeName, RecordedAt from the node clock, recordings.parts), so set, export and bin work. Control from the CLI (`mdma recordings record --input … / --stop / --status`), later the console and the 101 panel, with a level meter and elapsed time.

Decisions (Joakim):

- Record WAV, raw PCM: the capture thread only copies PCM into a buffer, a writer thread appends it. After stop, the WAV goes through the existing import pipeline (stage, flac encode, verify, facts) at background priority, with no second code path. The WAV stays in staging until it is verified, then is discarded like an imported take's staging copy; if the encode refuses, the WAV is kept through the existing `keep_wav` path.
- Cap each WAV at 2 GB as the DR-40X does (data chunk 2,146,404,096 bytes), the next part following without a gap, so the existing chain rules join them. Node-recorded parts get their own recorder profile (like `--profile dr-40x`).
- Rewrite the RIFF sizes and fsync every few seconds; a partial WAV found at startup is repaired and offered for import.

Constraints: recording never disturbs playback and vice versa (separate PipeWire nodes, RT-safe capture); count and report xruns; native rate and depth, never resampled; recognise the interface (USB ID, name; maybe the ADR-039 registry); no monitoring at first.

Order: after delete (D3-D5), the cover store (#173) and the console recordings view. Needs a planner pass and an ADR amendment (ADR-039 or new).
