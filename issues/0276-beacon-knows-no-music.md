---
status: doing
---

# The beacon knows nothing about music: node profiles

Step (a) of the beacon survey (Ludwig question 983), approved by Joakim (question 984: step (a) now, step (b), the move to its own repo `void-beacon`, when home automation starts; Ludwig task 985).

The beacon's stage5 configures MDMA itself: pipewire, the `/music` chown, the bandcamp seed, `TARGET_PACKAGES`, the music/metadata/cache partitions, the repo URL and the hostname. Make it generic:

- pipewire, `/music` and the bandcamp seed move into the INSTALL scripts of mdma-audio, mdma-bandcamp and mdma-admin.
- mdma-bandcamp becomes optional, like mdma-usb and mdma-share: a profile lists its required packages and its optional ones.
- What a node gets (required and optional packages, data partitions as `Os | Data(label)`, xbps repo) comes from node profiles, data files shipped by xbps packages (ADR-038, #88). A node has a list of profiles (a Pi may be a music player and a home-automation server at once); the beacon merges them and refuses conflicts (two profiles claiming one partition label). A profile has no hostname: the node's name is entered in the form, as today. The profile parses into types; the stages take it as input (the same seam as #57).

Kept unchanged, for SD cards and nodes in the field: the package name `beacon`, versions above 0.67.1, the GitHub Pages channel, `10-mdma.conf` owned by `beacon`, the partition labels, the hostname `welcome-to-mdma` (the beacon's own name, now a build parameter of the beacon image, which MDMA builds as `welcome-to-mdma`), the users `admin` and `mdma`, and the mounts `/boot`, `/music`, `/metadata`.

#133 (the beacon uses the console's visual language) stays; for the later split it is planned through utsikt (shared tokens).

## Done when

- The beacon's code names no music path, package or service; a provisioning with the MDMA profile produces the same system as today (tests in memory compare the plans).
- Merging two profiles, and refusing a conflict, is tested.
- Zero installed profiles are refused before any disk is touched.
- `just check`, `just test`, `just lint` pass. Nothing reaches a Pi without Joakim's yes.

## Decided (Joakim, Ludwig question 986)

- A node with zero installed profiles is refused before any disk is touched.
- The MDMA-303 layout is removed.
- `beacon` depends on `mdma-node-profile` until the split.
- The `chown -R /music` in the INSTALL scripts is filed as #281 (INSTALL chowns the whole library on upgrade).

Clarified (Joakim, Ludwig question 1044):

- A profile has no hostname. The node's name is entered in the form as today. `welcome-to-<name>` is the beacon's own name when it goes online, chosen by the project that packages its beacon image: MDMA builds `welcome-to-mdma`, a home-automation project named housebandit would build `welcome-to-housebandit`. It is a build parameter of the beacon image, not part of a profile.
- mdma-bandcamp becomes optional, like mdma-usb and mdma-share. A profile lists required packages and optional ones. All of MDMA's and the beacon system's optional void packages could be offered for install in the beacon already.

For S2: the beacon offers no optional package today. stage5 installs the fixed `TARGET_PACKAGES` list (bandcamp among them) and names neither mdma-usb nor mdma-share. Optional packages are offered only after provisioning, on the console's Updates page ("Optional plugins", `GET /api/plugins`, mdma-admin's `install-plugin`; ADR-038 §6.2): those are the packages tagged `tags="mdma-plugin"` in their template (mdma-capture, mdma-usb, mdma-share). The xbps tag is the existing marker the beacon could list from.

## S1 built (2026-12-25, `feature/beacon-music-into-packages`, merged c25d0e5e)

Packaging only; the beacon's behaviour is unchanged (its code stays for the nodes in the field, S2 removes it).

- mdma-audio ships `/etc/sv/pipewire/run` in `files/rootfs/` (not `files/pipewire/`, which would add a generated `log/run` the service never had), byte-equal to what stage5's `setup_pipewire_service` writes. Its INSTALL already links the wireplumber drop-in and enables the service. Revision 2.
- mdma-library's INSTALL creates `/music/by-artist`. `/music/downloads` is already created by mdma-bandcamp's INSTALL (its staging directory), so it stays there. Revision 2.
- stage5's run script is the constant `PIPEWIRE_RUN_SCRIPT`; the test `pipewire_run_script_matches_the_one_mdma_audio_ships` compares it with the packaged file (`include_str!`), so the two can't drift until S2.
- `/etc/sv/pipewire/run` goes from no xbps owner to mdma-audio. xbps 0.60.6, tried locally on a rootdir (not a Pi), overwrites an existing unowned file silently on install (it is not a `conf_files` entry, so no `.new-…`). The beacon then writes the same bytes. Removing mdma-audio now removes the file, so its new REMOVE drops the `/var/service/pipewire` and `/var/service/mdma-audio` links (not on an update), as mdma-admin's does. devops checks the upgrade on stage2.
