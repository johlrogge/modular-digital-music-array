---
status: open
roadmap: cli
---

# usb register help says to replug, but the card shows registered at once

Moved from GitHub #166.
Labels: bug

`mdma usb register --help` says to unplug and plug in again before `mdma usb devices` lists the device as registered. On stage2 with 0.46.0, `mdma usb register DR-40X --role recordings` was followed by `mdma usb devices` listing `sda1 Recordings: DR-40X (registered)` without a replug.

Done when the replug sentence is gone from the help, and from hicli's QUICKREF and docs if they say it, unless some path (e.g. a marker newly written to a card that had none) still needs it; then the note covers only that case.
