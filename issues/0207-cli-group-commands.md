---
status: open
roadmap: cli
---

# CLI: group related commands, with group-level options

Moved from GitHub #207.
Labels: enhancement

Joakim (2026-12-08): the `mdma` command tree has grown messy. Group related commands and give each group its own options, using hicli (see its QUICKREF.md; per-group options came in hicli 0.8.0, see #253).

First step: inventory today's commands (library, tracks, search, playlist, rekordbox, cdj, usb, upload, waveform, source, recordings, self-update, …) and propose a grouping: where `upload`, `usb import`, `rekordbox import` and `cdj stick` live (import and export groups?), which options (node, output format, `--dry-run`) move to group level, and a compatibility period with deprecated aliases for renamed commands.

Done when the grouping is agreed and built. Any hicli gap becomes a hicli issue.
