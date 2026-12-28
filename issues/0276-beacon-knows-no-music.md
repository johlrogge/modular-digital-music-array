---
status: doing
roadmap: onboarding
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

## S2 built (2026-12-25, `feature/node-profiles`, not merged)

Node profiles, ADR-071 (proposed; decided points are Joakim's, 984, 986, 1044).

- Format: `/usr/share/beacon/profiles.d/<name>.toml` with `packages` (required), `services`, `repository` (written as `/etc/xbps.d/10-<name>.conf`), `[[optional_package]]` (`name`, `checked` for pre-checked, `services` enabled only when chosen) and `[[user]]` (`name`, `groups`, `shell`). Unknown fields are refused. No hostname, no partitions yet (S3: a `[[partition]]` table).
- The new srcpkg `mdma-node-profile` (data only: `config_only=yes`, and the new `no_service=yes`) ships `mdma.toml`. `beacon` depends on it (revision 2).
- The pure component `node_profile` parses into typed names, merges profiles (order-independent) and refuses: zero profiles, one profile twice, a user with other groups or shell, a package required in one profile and optional in another, an optional package declared differently. `select` turns the merge and the form's choice into a `NodeInstall`, and refuses a choice not offered.
- The beacon reads `profiles.d` at runtime (`--profiles-dir`, default `/usr/share/beacon/profiles.d`). Without a usable profile the page shows why and no form; a post is refused before any stage runs and before the drives are read. The form offers each optional package as a checkbox; the wipe override re-posts the choice. `build_provisioning_plan` and stage 5 take the `NodeInstall` as an argument.
- Stage 5 names no MDMA package, service, user, path or repository (a test reads its source). It keeps the base system: `admin`, the Void base packages and the base services (`agetty-ttyAMA10`, `socklog-unix`, `sshd`, `dhcpcd`, `dbus`, `avahi-daemon`, `wpa_supplicant` with wifi).
- Tests in memory: `mdma.toml` with the defaults gives exactly the former `TARGET_PACKAGES`, services, `useradd` lines and `10-mdma.conf` (captured as literals before the constants were deleted); unchecking bandcamp drops its package and service.
- Removed from the beacon, each now in a package: `setup_pipewire_service` (mdma-audio's `files/rootfs/etc/sv/pipewire/run`, 0755, and its INSTALL's wireplumber drop-in; S1's drift test went with the constant), `setup_music_directory` (`/music/inbox` and `/music/by-artist` by mdma-library's INSTALL, `/music/downloads` and `/music/inbox` by mdma-bandcamp's, chowned there), `seed_bandcamp_config` (mdma-bandcamp's INSTALL), and the `/var/log/<package>` directories (every MDMA package's INSTALL makes its own). Without bandcamp chosen there is no `/music/downloads`; nothing else uses it.
- `verify-packages.sh` fails when `beacon` depends on no package with a profile; the SD image build fails when its rootfs has no profile.
- Later slice, not done: `welcome-to-mdma` as a build parameter of the beacon image.

After review (same branch):

- The beacon's self-update updates `beacon` and every installed package owning a file in `profiles.d` (`xbps-query -o`), so an SD card gets a newer profile; the dry run notices a profile-only update. Tested in memory through the `Host` seam of `network_fallback`.
- mdma-audio's WirePlumber drop-in link and mdma-bandcamp's default `bandcamp.conf` copy now exit 1 with a message on failure (no other INSTALL exited nonzero before; they warn as `<package>: ...` on stderr, which these follow). Revisions: mdma-audio 3, mdma-bandcamp 2. #281's chown is unchanged. mdma-playback's INSTALL still has its own, redundant, `|| true` copy of the WirePlumber link.
- `admin` is reserved at merge (`merge(profiles, reserved)`), shown on the index page; stage 5's check is gone.
- A refused POST answers with an error status: no profile 503, drives changed or layout refused 409.

Later slices:

- S3: partitions in the profile, and the removal of the MDMA-303 layout (986): `UnitType::Mdma303` (`types.rs`), its arm in `stage1_validate.rs:32` and its layout in `stage2_partition.rs:629`.
- S4: when provisioning stage2 (`mdma-stage2.local`), its log must show the packages' INSTALL lines running in the chroot (the pipewire service, the WirePlumber link, `/music`, `bandcamp.conf`), since the beacon no longer does those steps itself.

S2 merged (2026-12-25, develop 2eeaf642). For S4 to check on a card, from the review (read in the xbps source, not run on 0.60): the exit status of `xbps-query -o '<dir>/*'` when nothing matches, and of `xbps-install -n -u beacon <profile packages>` when all are up to date (`mdma-pkg` documents 17 for `-un` with nothing to do; if named targets also give 17, "up to date" would read as "Update check failed"). A failed INSTALL on a field node: #282.

## Held out of develop (2026-12-25, Joakim, Ludwig message 1081)

"Make sure the beacon changes go in a separate release. We need the UI revamp done and released on prod before changing the beacon." S1 and S2 were merged into develop and then reverted there (the reverts of c25d0e5e and 2eeaf642). The work lives on `feature/beacon-profiles` (develop as of 8603a512, both merges included); S3 and later slices merge into that branch, not develop. After the UI revamp's release reaches production, `feature/beacon-profiles` comes back into develop (reverting the two reverts) for a release of its own. The stage2 packages from S1 (mdma-audio and mdma-library 0.67.1_2, Ludwig question 1054) stay installed there; they hold the same bytes as before.

## Checked on stage2 (2026-12-27, Joakim, Ludwig message 1419)

Joakim checked #276 on stage2. The work stays on `feature/beacon-profiles` until the UI revamp's release reaches production (1081), then comes back into develop for a release of its own.

Where it stands (2026-12-28): checked on stage2 (1419) and held by Joakim's 1081 until the UI revamp's release is on production. That release is 0.68.1 (0.68.0 never built). Once production runs 0.68.1, `feature/beacon-profiles` comes back into develop (reverting the reverts, then S3/S4) for a release of its own; the coordinator does that merge.

## Back in develop (2026-12-28, Joakim, Ludwig 1578)

Production runs 0.68.1, so S1 and S2 come back into develop on `feature/beacon-profiles-return`: the revert 0a7e3022 is reverted. Templates follow today's 0.68.1: beacon, mdma-audio, mdma-bandcamp and mdma-library at 0.68.1_2 (their package contents change again), mdma-node-profile new at 0.68.1_1; mdma-capture and mdma-usb change only a comment and stay 0.68.1_1. S3 (on `feature/beacon-profiles`) and S4 are not in this branch.

Where it stands (2026-12-28): S1 and S2 are back in develop (the revert of 0a7e3022), at 0.68.1 (beacon, mdma-audio, mdma-bandcamp, mdma-library _2; mdma-node-profile _1). Left: S3 (partitions from profiles, on feature/beacon-profiles, a plain merge) and S4 (a provisioning log on stage2 showing the packages' INSTALL lines; the exit codes of `xbps-query -o` with no match and `xbps-install -n -u` when up to date). Open question to Joakim (Ludwig 1618): whether his 1419 check ran S3's build.
