---
status: open
roadmap: onboarding
---

# Beacon: one main track, optional side quests, clear "done" and hand-off to the console

Moved from GitHub #194.

From the first beta tester's onboarding (2026-12-06): the beacon page is overwhelming.

Done when:

- the required steps (disk, node name, install) form one main track, in order;
- optional parts (Wi-Fi, several SSH keys, console password, serial console) are collapsed side quests;
- the beacon says clearly when installation is done;
- then, on the user's button press, it reboots, waits for the console on the new hostname, and takes the user to `http://<node>.local`.

The UI is in `projects/mdma-beacon` (`templates/index.html`, `routes/provision.rs`). Ties in with #193.
