---
status: dropped
why: nodes are at 0.67, so a target below 0.55 no longer comes up.
---

# self-update: warn before installing a version without self-update

Moved from GitHub #196.

Testing 0.55.0 (2026-12-06): `mdma self-update 0.54.1`, or the default node-matching when the node is older than 0.55.0, installs a CLI without `self-update`, and getting back needs the curl installer. Otherwise download, checksum and atomic replace of both binaries worked on Linux x86_64.

Done when a target below 0.55.0 prints that the installer (Settings > Command line) will be needed to update again and asks for confirmation or `--yes`; or the default downgrade below 0.55.0 is refused and allowed only with an explicit VERSION.

Closed without doing: nodes are at 0.67, so a target below 0.55 no longer comes up.
