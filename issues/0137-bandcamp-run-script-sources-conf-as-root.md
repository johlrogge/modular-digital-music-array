---
status: done
---

# mdma-bandcamp run script sources an mdma-writable conf as root

Moved from GitHub #137.
Labels: bug

`void-packages/srcpkgs/mdma-bandcamp/files/mdma-bandcamp/run` runs as root and sources `/etc/mdma/bandcamp.conf` with `. "$CONF"`. `/etc/mdma` is `root:mdma 2775`, so any `mdma` process can replace the file, and its shell then runs as root at the next restart. On beacon nodes `mdma` is in wheel anyway (#157), but it is privilege escalation by design.

Done when the conf is never sourced as root: the run script reads only `MDMA_BANDCAMP_USERNAME` (with `sed` or `grep`), or mdma-bandcamp, running as `mdma`, reads it itself. See also #142.

Done: 644b3fac (feat(bandcamp): answer Describe and own config via Get/SetConfig) / void-packages/srcpkgs/mdma-bandcamp/files/mdma-bandcamp/run
