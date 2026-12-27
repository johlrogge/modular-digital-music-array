---
status: dropped
why: hypothetical; there is no Void mdma-* package.
---

# xbps repo order: a Void mdma-* package would shadow ours

Moved from GitHub #159.
Labels: bug

Our repo is in `/etc/xbps.d/10-mdma.conf` (`projects/mdma-beacon/src/provisioning/stage5_configure.rs:526`); Void's main repo is `00-repository-main.conf`, which sorts first. If xbps takes a package from the first repo that has it, a Void package named `mdma-*` (or `beacon`) would silently replace ours for update-all and plugin install. Void is trusted with root already, so it isn't escalation. The console helper's `install-plugin` is bound to our repo URL; update-all isn't.

Done when xbps repo precedence is verified on stage2, our conf sorts before Void's if needed (e.g. `00-mdma.conf`; ours only shadows names we ship), and existing nodes are migrated through a package INSTALL, not by hand.

Closed without doing: hypothetical; there is no Void mdma-* package.
