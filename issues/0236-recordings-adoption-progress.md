---
status: open
roadmap: recordings
---

# Recordings: adoption progress (part, phase, percent) in the console

Moved from GitHub #236.
Labels: enhancement

Follow-up to the "Saving…" row: wire the existing import progress into capture adoption in mdma-usb (today `store.stage(..., &mut |_| {})` drops it) and show e.g. "Saving · part 1/2 · encoding 43 %".

Measure first: read mdma-usb's `PhaseTiming` logs on stage2 for a capture of about an hour, to see where the roughly 10 minutes go (copy, encode, verify; adoption runs at idle priority on one thread while playing).

Joakim's idea (2026-12-19): hash the PCM while recording (PcmHash per part in the manifest), so adoption verifies the encoded FLAC against it instead of reading the WAV once more. Weigh it once the logs show where the time goes.

Done when the console shows adoption progress by part, phase and percent.
