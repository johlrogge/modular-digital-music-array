---
status: open
roadmap: updates
---

# A failed INSTALL leaves an update's packages unconfigured until the next release

Since #276 S2 (develop 2eeaf642), mdma-audio's INSTALL exits 1 when its WirePlumber link can't be made, and mdma-bandcamp's when it can't seed `bandcamp.conf`, so provisioning fails loudly where the beacon used to check. On a node in the field, per the review's reading of the xbps source (not run): xbps leaves that package "unpacked", stops its configure loop so later packages of the same transaction stay unpacked too, and exits nonzero, so `mdma-pkg update-all` and the Updates page report a failure. A later `xbps-install -u` with nothing newer does not configure them again; only `xbps-reconfigure -a` or the next release does, and `mdma-pkg` has no reconfigure step.

Also: mdma-playback's INSTALL still makes the same WirePlumber link with `|| true`, a second place for one concept.

Done when a failed update can be finished from the Updates page (or `mdma-pkg` reconfigures after a failed transaction, saying so), the recovery is in `docs/runbook.md`, the link lives in mdma-audio only, and the half-configured case is shown on stage2.
