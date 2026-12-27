---
status: dropped
why: moot while mdma has NOPASSWD sudo (#157); revisit with #157.
---

# Give mdma-bandcamp its own config dir; return /etc/mdma to root 0755

Moved from GitHub #142.
Labels: enhancement

`/etc/mdma` is `root:mdma 2775` without a sticky bit, so any `mdma` process can create, rename or delete entries in it, including the root-owned `bandcamp.conf`. mdma-bandcamp's `INSTALL:14-15` runs `[ ! -f conf ] && cp example conf` as root there: a dangling symlink defeats `-f` and `cp` writes through it (file clobbering, not escalation). A sticky bit would break the rename over the root-owned conf.

Done when:

- the service has a directory it owns, `mdma:mdma 0700` (`/var/lib/mdma/bandcamp/` or `/etc/mdma/bandcamp/`);
- `/etc/mdma` is back to `root:root 0755`, and the console run script no longer creates it;
- the run script migrates `bandcamp.conf` and `bandcamp-cookies.json` once, and the `--conf` and `--cookies` defaults follow;
- the permission model is recorded in ADR-038 §6.5.

See also #137.

Closed without doing: moot while mdma has NOPASSWD sudo (#157); revisit with #157.
