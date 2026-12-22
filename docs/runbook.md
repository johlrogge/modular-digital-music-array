# Runbook: operating the Pis

Back to the [root README](../README.md). Rules for agents are in [CLAUDE.md](../CLAUDE.md); the release procedure is in [RELEASING.md](../RELEASING.md).

## 1. Hosts and access

| Host | Role | Notes |
|------|------|-------|
| `mdma-johlyroger.local` | Production (ssh alias `pi`) | Holds the music library. |
| `mdma-stage2.local` | Test | Verify provisioning and deploy changes here first. |
| `welcome-to-mdma.local` | Any unprovisioned Pi in beacon mode | Both Pis report this name until provisioned. |

The ssh agent holds the key: in a session, Ludwig's ssh agent. Never name a key file.

```
ssh -4 admin@mdma-stage2.local
ssh -4 admin@mdma-johlyroger.local
```

A beacon-mode Pi takes `ssh root@welcome-to-mdma.local`. Its password is a secret in Bitwarden Secrets Manager: the documented default unless the node was given another.

The `.local` names resolve to an IPv6 address and an IPv4 address, IPv6 listed first. Always use `-4`, and check IPv4 explicitly (`getent ahostsv4`, `ping -4`) before concluding a name doesn't resolve. Use the name, not the IP. The CLI takes its node from `MDMA_NODE`, for example `mdma --node mdma-stage2.local ping`.

The rule "never wipe or delete `/music`" is in [CLAUDE.md](../CLAUDE.md).

## 2. Before touching a Pi

1. Name the host in full. The alias `pi` is production.
2. Run `hostname` on it and check it is the one you meant.
3. Check whether music is playing. Deploying audio, playback or the gateway stops it; ask first.
4. Stage2 before production. Production needs Joakim's OK, even to read.

## 3. Deploying

- **While developing:** `just deploy-<service>` builds a develop build and installs it on a host (`deploy-console`, `-library`, `-playback`, `-audio`, `-capture`, `-gateway`, `-bandcamp`, `-acid`, `-admin`, `-usb`, `-cli`, `-tui`). There is no default host: give it as the `host` argument or `PI_HOST`, e.g. `just deploy-console mdma-stage2.local`. Without one the recipe stops with an error. Production (`mdma-johlyroger.local`, alias `pi`) needs `--production` after the host. The recipe refuses without; the check runs before the cross build and again before the copy. `PI_HOST` can't carry production: give the host on the command line, `just deploy-console mdma-johlyroger.local --production`. Release packages never go this way.
- **Releases:** through the console's Updates page (Settings > Updates): Check for updates, then Update all. Stage2 first, then production. Never imitate it with `xbps-install` and `sv restart` over SSH; verify read-only afterwards. See RELEASING.md step 10 for the routes, the status file and the one-time bootstrap for old nodes.
- If the Updates page is broken or rough, that is a finding: stop, report, file an issue. A manual fallback needs Joakim's OK and is recorded as a workaround.

## 4. Hardware and power

- **Production** runs on the official Raspberry Pi 5 power supply (27 W, USB-PD 5 A) since 2026-12-03. It ran on PoE before, which the firmware limited to 900 mA and which was flaky. Confirm `max_current` is 5000 on the next visit (unverified; the Pi 5 limits USB to 600 mA unless a 5 A supply is detected or `usb_max_current_enable=1` is set, ADR-019:97).
- **Stage2** has a 5 A USB-PD supply.
- The DAC has its own power supply, so USB current limits on production don't starve it.
- The two Pis are stacked, stage2 on top of production.
- **USB ports on production** (unverified, from Joakim's notes): DACs on the black USB2 ports; the blue USB3 ports for the Tascam and sticks (a stick on a USB2 port read at about 4.5 MB/s). DACs are UAC2, which is USB2 High Speed anyway.
- **Case:** the Argon NEO 5 M.2 is suspected in the NVMe and Wi-Fi problems (#69) and covers the SD slot, which the beacon needs. A replacement is wanted to be fanless, with the SD slot accessible, room for a touch screen, and Wi-Fi that works with NVMe present. No decision yet.

## 5. Shutdowns and hangs

Don't blame software first.

1. Look for `acpid: button/power PBTN` in the log (socklog). A PBTN event is an orderly shutdown from a power-button press, not a brownout. Stage2's were most likely the chassis pressing the button; no software fix is wanted (unverified — Joakim to confirm). A single short press is deliberately an orderly shutdown.
2. Run `vcgencmd get_throttled` (unverified). `0x0` means no undervoltage or throttling since boot.
3. Logs live on the same NVMe that may hang, so missing log lines cannot tell a dropped disk from stuck I/O or a userspace freeze. Capture a serial console instead of inferring from the persisted log.

Known hangs: #69 (NVMe dropout, blue LED blinks at a fixed rate), #74 (freeze after an ethernet pull, solid green, blue LED dark, ping still works), #138 (serial logging plan).

**Serial console.** A USB serial adapter on the laptop, 115200 baud, `picocom` (in devenv.nix), on the 3-pin JST debug connector. The Pi 5 has no `serial0` alias: the connector is `/dev/ttyAMA10`. Provisioning writes `console=ttyAMA10,115200 console=tty1` to `cmdline.txt` and enables the `agetty-ttyAMA10` service (#186, `stage5_configure.rs`). The GPIO 14/15 UART stays silent until `config.txt` enables it. Ask Joakim before editing `config.txt` on a node.

## 6. Reinstall

Reinstall a Pi from a beacon (SD card), with repartitioning. Wiping is for stage2 only, never production, and only after confirming with Joakim what on it should survive.

1. Release, then build the beacon SD image from the current release with `just create-image` (needs sudo). It runs `pkg-build-all` first and installs the beacon from the local repo, so check out the release tag. The image is `~/mdma-images/output/mdma-beacon-YYYYMMDD-rpi5.img.xz`.
2. Boot the Pi from the beacon SD and provision it (WipeAll).
3. Check the EEPROM boots NVMe before SD afterwards. Provisioning sets `BOOT_ORDER_NVME_FIRST` (`0xf164`: USB, NVMe, SD; `stage5_configure.rs:1405`, `routes/boot_order.rs`).
4. Restore what the node needs from production (for example the Bandcamp login) only with Joakim's OK.

**Proving a kernel upgrade can't brick it (#128, from #65).** A node provisioned before 0.26.1 had p1 at `/boot/firmware`, and a kernel update booted a stale kernel. To prove the fix, put an older `rpi-kernel` `.xbps` on the node (for example from `/var/cache/xbps`), upgrade, check that p1's `kernel8.img` matches `/lib/modules` and `mdma admin boot-health` is healthy, then reboot with `mdma admin reboot`.

## 7. Devices

**Tascam DR-40X** (storage mode, plugged into the node's USB):

- Use a USB data cable. With a power-only cable stage2 shut down on plug-in (#145). On the first production plug-in, check for PBTN, `get_throttled` and undervoltage.
- Storage mode shows USB ID `058f:6335` (an Alcor card reader), exFAT label `DR-40X`, files `MUSIC/YYMMDD_NNNN.wav`, 24-bit/96 kHz stereo PCM. Parts split at about 2.1 GB (2,146,404,140 B, ADR-039:29) and continue as the next sequence number.
- The filename gives the take's date; the mtime is its end, so the start = mtime − duration (ADR-039 §6). The recorder doesn't adjust for daylight saving; a stale clock shifts takes by an hour.
- The recorder leaves the exFAT dirty flag set, so the kernel warns on every mount.

**Test sticks.**

- `MDMA_TEST` (233 GB FAT32) is the designated test stick: it may be wiped for `mdma cdj stick --replace` and USB import tests.
- `JOHLYROGER` is the real rekordbox stick: read-only, never write to it. Mount sticks read-only (`-o ro,utf8`; unverified, and `utf8` is a vfat-only option) when only reading.
- Confirm before `--replace` on any other stick.
