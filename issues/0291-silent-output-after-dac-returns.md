---
status: open
roadmap: reliability
---

# The player stays on the silent output after the DAC comes back

On stage2 (2026-12-27), the audio service had logged "No usable speaker: switching to the silent output and muting" when the iFi DAC was away. Once Joakim plugged it back in, the DAC was listed in `mdma playback outputs`, but pressing play still ran the silent output: no PipeWire stream, and the API said output "absent". Only `mdma playback set-output <the iFi sink>` (or a seek) brought the speaker back ("Leaving the silent output: trying the speaker again").

Expected: when the chosen speaker reappears, the next play uses it (or the console offers it), without a command. Done when, on stage2, unplugging and re-plugging the DAC and then pressing play in the console plays through the DAC, and the log shows the new path ran.

Seen again (2026-12-27, the full deploy of develop to stage2): after mdma-audio restarted with the DAC plugged in all along, the player said output "absent" until `mdma playback set-output` chose the DAC again. So a restart alone loses the speaker too, not only an unplug.

Root cause (2026-12-28, the minion's trace): the restart case is not a bug. The engine opens no output until the first track loads (`ensure_output`); until then `status()` reports `OutputHealth::Absent` (pinned by `loaded_reports_absent_output_before_any_load`), and the first track opens the saved speaker (test `a restart opens the saved speaker at the first track`). The replug case is ADR-064 §6 as decided ("the node never returns to a speaker by itself"), pinned by `once_silent_a_fresh_load_does_not_try_the_device_and_keeps_its_own_rate`. Waits for Joakim: amend §6, and/or tell "not opened yet" apart from "absent".
