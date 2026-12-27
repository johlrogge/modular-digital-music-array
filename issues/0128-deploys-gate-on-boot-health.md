---
status: dropped
why: production updates only through the Updates page, the console reboots through boot-health, and nodes from 0.26.1 on have p1 at /boot.
---

# Deploys must gate on boot-health and reboot through the guard

Moved from GitHub #128.
Labels: bug

On 2026-11-19 prod, provisioned before v0.26.1 and never migrated with `migrate-bootfs`, still had p1 at `/boot/firmware`. The 0.41.0 deploy's `xbps-install -Su` pulled `rpi-kernel` 6.12.114_1, which wrote `/boot` on the root fs, so p1 kept the 6.12.95 kernel while its modules were removed. A plain `reboot` over ssh bypassed the guard; the old kernel couldn't load `cfg80211`/`brcmfmac`/`af_packet`, so no DHCP, no mDNS, clock at 1970. Recovered from a beacon SD by copying the kernel to p1 and running `migrate-bootfs --apply`; prod is now on 6.12.114 with p1 at `/boot`. The guard (`mdma admin boot-health`, `mdma admin reboot`, v0.26.1) existed, but no deploy path used it.

Done when:

- deploy recipes and the devops procedure run `mdma --node <host> admin boot-health` before `xbps-install -Su`, and refuse, pointing at `migrate-bootfs`, if p1 isn't at `/boot`;
- they run `boot-health` again afterwards and reboot only with `mdma admin reboot`;
- the devops docs (`.claude/skills/mdma-devops/` then, `docs/runbook.md` now) cover `migrate-bootfs`, the beacon-SD recovery (mount NVMe ro, copy kernel, dtbs, overlays, `start*` and `fixup*` to p1, keep `cmdline.txt` and `config.txt`) and the guard;
- it's considered whether `boot-health` should refuse the kernel update itself on the old layout, for example through an xbps pre-install check.

Also: `migrate-bootfs` leaves `/etc/fstab` at 0600 (it moves a `mktemp` file into place); it should be 0644, like `/etc/fstab.pre-65`.

Closed without doing: production updates only through the Updates page, the console reboots through boot-health, and nodes from 0.26.1 on have p1 at /boot.
