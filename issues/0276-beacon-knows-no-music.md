---
status: doing
---

# The beacon knows nothing about music: node profiles

Step (a) of the beacon survey (Ludwig question 983), approved by Joakim (question 984: step (a) now, step (b), the move to its own repo `void-beacon`, when home automation starts; Ludwig task 985).

The beacon's stage5 configures MDMA itself: pipewire, the `/music` chown, the bandcamp seed, `TARGET_PACKAGES`, the music/metadata/cache partitions, the repo URL and the hostname. Make it generic:

- pipewire, `/music` and the bandcamp seed move into the INSTALL scripts of mdma-audio, mdma-bandcamp and mdma-admin.
- What a node gets (packages, data partitions as `Os | Data(label)`, xbps repo, hostname) comes from node profiles, data files shipped by xbps packages (ADR-038, #88). A node has a list of profiles (a Pi may be a music player and a home-automation server at once); the beacon merges them and refuses conflicts (two profiles claiming one partition label or hostname). The profile parses into types; the stages take it as input (the same seam as #57).

Kept unchanged, for SD cards and nodes in the field: the package name `beacon`, versions above 0.67.1, the GitHub Pages channel, `10-mdma.conf` owned by `beacon`, the partition labels, the hostname `welcome-to-mdma`, the users `admin` and `mdma`, and the mounts `/boot`, `/music`, `/metadata`.

#133 (the beacon uses the console's visual language) stays; for the later split it is planned through utsikt (shared tokens).

## Done when

- The beacon's code names no music path, package or service; a provisioning with the MDMA profile produces the same system as today (tests in memory compare the plans).
- Merging two profiles, and refusing a conflict, is tested.
- `just check`, `just test`, `just lint` pass. Nothing reaches a Pi without Joakim's yes.
