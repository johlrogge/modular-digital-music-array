---
status: open
roadmap: updates
---

# mdma-library's and mdma-bandcamp's INSTALL chown the whole library on every upgrade

`void-packages/srcpkgs/mdma-library/INSTALL` runs `chown -R mdma:mdma /music /metadata /run/mdma`, and `mdma-bandcamp/INSTALL` runs `chown -R mdma:mdma /music /run/mdma /var/lib/mdma`, on every install and upgrade. Each walks every file of the music library, so an upgrade's time grows with the library, and the two packages both claim `/music`. Both end in `2>/dev/null || true`, so a failure is silent.

Found while planning #276 (the beacon knows nothing about music); Joakim chose to file it on its own (Ludwig question 986).

Done when an upgrade sets the ownership of the directories it creates, not of every file under them, one package owns `/music`'s ownership, and a failure is reported, not swallowed.
