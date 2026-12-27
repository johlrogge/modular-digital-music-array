---
status: open
roadmap: rekordbox
---

# Stick import: a stick that drops out reads as cancelled; console still shows running

Moved from GitHub #224.
Labels: bug

On prod (0.65.0, 2026-12-15), during a rekordbox import from JOHLYROGER (SanDisk 0781:55a9), the kernel logged a UAS abort, device reset and I/O errors, then a USB disconnect and re-enumeration. mdma-usb logged `poller: medium removed disk=sda`, then `rekordbox import: over applied=0 broken=0 cancelled=true` at 138 of 263 files read, with no `cancel asked` line. The console never showed the job as ended.

Done when the job ends as "the stick disconnected", not a user cancel, and the console shows that it ended and why. Possibly: offer to continue when the same stick (same uuid) returns; files already read are in the hash cache. Pointers: `projects/mdma-usb/src/drive_import/mod.rs` (around 330-358 and 443) handles a removed medium as a cancel; check whether that path publishes the final job state.

Out of scope: disabling UAS for this stick model; the owner doesn't want kernel quirks for one model.
