---
status: done
---

# Prod resamples 44.1 kHz to 48 kHz; the 384 kHz config has no effect

Moved from GitHub #127.
Labels: bug

On prod at 0.41.0 (2026-11-19), `pw-top` showed the iFi sink at 48000 Hz and mdma-audio's stream at 44100 Hz, so PipeWire resampled and playback wasn't bit-perfect. `/metadata/audio-output.json` asks for 384000 and the iFi supports it, but `/etc/pipewire/pipewire.conf.d/10-mdma-rates.conf` allows only `[ 44100 48000 88200 96000 ]` (no 176400, 192000 or 384000). And though 44100 is allowed, the clock didn't follow the stream: perhaps `node.rate`, how the stream is created, or the sink already running at 48k.

Direction from Joakim (2026-11-19, not scheduled): single-track listening plays at the track's own rate, bit-perfect, with the graph clock following it when the DAC supports it. Mixing two decks can't be bit-perfect and must not change rate mid-mix: a mix rate of the highest deck rate, or a fixed one such as 96 kHz. The design must cover the switch between modes, for example only at a quiet point or when a deck loads.

Done when it's decided what the output's `sample_rate` means, the allowed rates match what the DAC supports (extended, or derived from `max_sample_rate`), and mdma-audio requests the track's rate (`node.rate` / `node.force-rate`), so `pw-top` shows sink and stream at the track's rate. Related: #126 (configured output not connected).

Done: aee662c9 (fix(audio): plan stream rate per track and sink, set node.rate) / void-packages/srcpkgs/mdma-audio/files/rootfs/usr/share/pipewire/pipewire.conf.d/10-mdma-rates.conf; policy in 7550f01b (docs(adr): record stream rate policy in ADR-041) / docs/adr/041-stream-rate-follows-the-track.md
