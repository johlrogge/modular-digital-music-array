---
status: open
roadmap: reliability
---

# The player stays on the silent output after the DAC comes back

On stage2 (2026-12-27), the audio service had logged "No usable speaker: switching to the silent output and muting" when the iFi DAC was away. Once Joakim plugged it back in, the DAC was listed in `mdma playback outputs`, but pressing play still ran the silent output: no PipeWire stream, and the API said output "absent". Only `mdma playback set-output <the iFi sink>` (or a seek) brought the speaker back ("Leaving the silent output: trying the speaker again").

Expected: when the chosen speaker reappears, the next play uses it (or the console offers it), without a command. Done when, on stage2, unplugging and re-plugging the DAC and then pressing play in the console plays through the DAC, and the log shows the new path ran.

Seen again (2026-12-27, the full deploy of develop to stage2): after mdma-audio restarted with the DAC plugged in all along, the player said output "absent" until `mdma playback set-output` chose the DAC again. So a restart alone loses the speaker too, not only an unplug.
