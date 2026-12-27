---
status: open
roadmap: security
---

# mdma user is in wheel (NOPASSWD ALL): no real privilege boundary

Moved from GitHub #157.
Labels: bug

`projects/mdma-beacon/src/provisioning/stage5_configure.rs` (around 286-293) creates the service user with `useradd -G wheel,audio,video mdma`, and lines 326-336 enable `%wheel ALL=(ALL:ALL) NOPASSWD: ALL`. The console narrowed itself to one sudo helper (`/usr/libexec/mdma/mdma-pkg`), but any shell as `mdma` (ssh, `su`, a service without chpst) is full root. The console being outside wheel at runtime (chpst dropping groups, sudo's `group_source`) is accidental and unverified.

Done when:

- checked on a Pi: `grep Groups /proc/<console pid>/status`, `sudo -l -U mdma`, and whether anything relies on `ssh mdma@… sudo …` (e.g. the devops `justfile-recipes.just:279`, `ssh mdma@... mdma-update`);
- stage5 no longer adds `mdma` to wheel;
- existing Pis are migrated (`gpasswd -d mdma wheel`) through a release INSTALL, not by hand;
- an ADR records it: "Console privilege boundary: mdma unprivileged, a single sudo helper".
