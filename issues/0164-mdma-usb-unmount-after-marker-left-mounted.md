---
status: dropped
why: a small refactor, untouched.
---

# mdma-usb: unmount once after a marker write left the card mounted

Moved from GitHub #164.
Labels: enhancement

From the slice 3a review. When `WriteMarker` answers `MarkerWritten { unmount_error: Some(..) }`, the registrar registers the medium and warns, but the card stays mounted read-write, and every later read is refused ("already mounted (ReadWrite)") until mdma-usb restarts and `unmount_leftovers` runs. Unlikely now that the RW mount is root-only and detaches on busy.

Done when, on `LeftMounted`, the registrar sends one `Unmount` for that device and logs the result, with a test on the fake hardware.

Leave unless seen on hardware: a write slower than the 30 s `ADMIN_TIMEOUT` reports `MarkerNotWritten` while admin finishes it, and a retry writes the card a second time with a new id.

Closed without doing: a small refactor, untouched.
