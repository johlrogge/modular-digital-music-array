# ADR-041: Stream rate follows the track; the engine resamples only when the device can't

## Status

Accepted, 2026-11-30 (Joakim decided the policy on 2026-11-19). Implemented on develop (aee662c9).

- **Amends:** ADR-028 §5. The target that `needs_new_output` compares is now the planned stream (§1 below), not a bare rate, and an output switch reuses the seek path (§2).
- **Builds on:** ADR-028 (output health, re-creation after a stall), ADR-036 §7 (no invented sample rate; `plan_stream` needs a known source rate).
- **Related:** ADR-017 §2.5 (output commands name no deck), ADR-031 (seek).

## Context

- **#127:** prod resampled 44.1 kHz to 48 kHz, and a 384 kHz config had no effect.
- **#149:** an output switch opened the stream at the sink's maximum rate, so playback ran 17× too fast.
- **#150:** the stream never set `node.rate`, so the PipeWire graph stayed at 48 kHz and PipeWire resampled.
- **Joakim's policy (2026-11-19):**
  - Single-track listening is bit-perfect at the track's rate when the DAC supports it.
  - Future two-deck mixing uses one stable rate (the max of the decks, or a fixed 96k) and never switches mid-mix.

## Decision

1. **One place chooses the stream rate.** `plan_stream(source_rate, &SinkRates)` in `playback_engine/src/stream_rate.rs`:
   - picks the track's rate if the sink supports it;
   - otherwise the smallest `STANDARD_RATES` entry at or above the source rate that the sink supports;
   - otherwise the largest rate the sink supports.
   - It never picks the sink's maximum just because it is the maximum.
   - When the sink rates are unknown, the result is the source rate, marked `Unchecked`.
2. **Every path goes through it.** Load, preload, seek and output switch all call `plan_stream`.
   - An output switch reuses the seek path.
   - A preload is registered only when its planned rate equals the open output's rate. Otherwise the next track takes a fresh load.
3. **Our engine resamples; PipeWire never does.**
   - When the plan differs from the source rate, the engine resamples with rubato.
   - The outcome is `Conversion { BitPerfect, Resampled { from, to }, Unchecked }`. It is visible in the engine status, on the protocol (`AudioOutputConfig.conversion`) and in the CLI.
4. **The graph follows the stream.** The PipeWire stream sets `node.rate=1/<rate>`.
5. **Sink rates come from the device.**
   - They are read from pw-dump `EnumFormat`, with DSD formats ignored.
   - They are resolved lazily, because of a boot race. The default sink is found through the `default.audio.sink` metadata.
   - Resolution has a 2 s timeout, and it runs again after an output stall or an open failure.
6. **mdma-audio owns the PipeWire clock config.**
   - The package ships `/usr/share/pipewire/pipewire.conf.d/10-mdma-rates.conf`, whose allowed-rates equal `STANDARD_RATES`. A test enforces this.
   - `/usr/libexec/mdma/apply-pipewire-rates` applies it. The script is chroot-safe, signals only `_pipewire`'s instance, restarts only on change, and removes the legacy `/etc` copy.
7. **The RT callback never allocates or logs.**
   - Its scratch buffer is sized per rate when the stream is created.
   - Events are counted in atomics.

## Alternatives considered

- **Open the stream at the sink's maximum rate.** Rejected: this caused #149, and for a capable DAC it is never bit-perfect.
- **Let PipeWire resample.** Rejected: this caused #127 and #150. Its quality and whether it happens at all are invisible to us, and a config change could not reach the stream.
- **A fixed output rate (e.g. 48k or 96k) for listening.** Rejected for single-track listening by the policy above. It stays a candidate for mixing.

## Consequences

- Output is bit-perfect on capable DACs. On stage2, pw-top showed the stream and the Fosi Q6 sink at the same rate for 44.1 and 48 kHz tracks.
- 48k-only devices, such as the Tascam DR-40X interface, get high-quality engine resampling, and gapless playback still works.
- Mixing (future) will plan one rate for both decks with the same function family, following the stable-rate policy.
- A change of the default sink is only seen after a stall.
- RT event counters are reported only on flush; reporting on gapless advance is tracked in #153.
