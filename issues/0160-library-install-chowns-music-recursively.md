---
status: dropped
why: duplicate of #281, which covers both packages.
---

# mdma-library INSTALL runs chown -R on /music every upgrade

Moved from GitHub #160.
Labels: bug

mdma-library's INSTALL runs `chown -R mdma:mdma /music /metadata` on every upgrade. On a large library it rewrites every file's inode metadata each update. And since both trees are owned by `mdma`, root-run steps inside them can be redirected by symlinks planted as `mdma`; whether `chown -R` follows them needs checking. The mdma-usb INSTALL uses `mkdir -m` plus `chown -h` for this reason.

Done when the INSTALL only creates and chowns the top-level directories when missing, never recurses on upgrade, and if recursion is ever needed uses `chown -R -h` (`-P`) without following symlinks. Music files are never deleted or modified.

Closed without doing: duplicate of #281, which covers both packages.
