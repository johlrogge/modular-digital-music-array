---
status: open
roadmap: updates
---

# Make Bandcamp an optional source package

Moved from GitHub #206.
Labels: enhancement

Joakim (2026-12-08): mdma-bandcamp should become optional, like mdma-usb (`tags="mdma-plugin"`, offered under Optional plugins on the Updates page, not installed by provisioning).

Done when:

- provisioning and Update all no longer pull it in, while an installed node keeps it and keeps updating it;
- its console UI sits on the extension points (ADR-049), with no built-in Bandcamp parts left in the console;
- the CLI's `mdma source bandcamp …` says "not installed" clearly (gateway discovery already handles a missing socket);
- identity and dedup (ItemId, purchase absorption, ADR-013) still work with Bandcamp facts present and the service absent;
- the README and onboarding wording follow.
