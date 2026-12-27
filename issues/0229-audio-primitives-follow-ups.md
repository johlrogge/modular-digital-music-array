---
status: open
roadmap: grid-editor
---

# Audio primitives follow-ups: envelope NaN, invented channel count, one SampleRate

Moved from GitHub #229.
Labels: enhancement

From the architect review of ADR-054 W1 (feature/spectrum-format, 2026-12-16):

1. `components/waveform/src/lib.rs` (around 220-232) lets non-finite samples reach `sum_sq` and the filters. The envelope should treat them as silence and ignore them for the peak, as the spectrum does, bit-identical for finite input.
2. audio_decoder invents a channel count, `channels.map(..).unwrap_or(2)` (around `lib.rs:326`). Per ADR-036 §7 it should be a typed error, as `MissingSampleRate` already is.
3. `SampleRate` exists as separate newtypes in waveform, audio_hash, audio_transcoder and rekordbox_import: a candidate for one shared primitive.

Done when all three are fixed, with tests.
