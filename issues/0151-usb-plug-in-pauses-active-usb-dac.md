---
status: dropped
why: diagnostics for a click hunt that isn't open; they come back with the next audible fault.
---

# Plugging in a USB device can briefly pause playback on the active USB DAC

Moved from GitHub #151.
Labels: bug

On stage2 (2026-11-30), while playing through a Tascam DR-40X over USB, plugging in a Fosi Q6 made the kernel disconnect the active Tascam, which re-enumerated within about 0.5 s. The mdma-audio stream went Streaming, Paused, Streaming: about 1.4 s of silence, heard as playback stopping. mdma-audio logged nothing. `get_throttled` was 0x0; a brief dip on the shared USB bus is likely but not proven.

To find out: electrical or software (reproduce with a powered hub and other ports), and whether mdma-audio should detect and log the stall, or recover the stream. Related to #145.

Done when the cause is known, and a stall on the active output is at least logged by mdma-audio rather than passing silently.

Closed without doing: diagnostics for a click hunt that isn't open; they come back with the next audible fault.
