---
status: open
roadmap: reliability
---

# Wifi drops off the network when idle (power save on); network daemon logs are lost

Moved from GitHub #89.
Labels: bug

On 2026-11-03 stage2 (0.32.0, wifi only) sat idle from 06:55 UTC and later answered no ping or mDNS, while userspace was alive (a short button press shut it down cleanly). Nothing was logged in about 9 hours. Two findings: brcmfmac enables power save at boot (`iw dev wlan0 get power_save` says `on`), a known cause of an idle BCM43455 going silent; and the `log/run` of wpa_supplicant, dhcpcd and avahi-daemon use `vlogger`, writing to a `/dev/log` that doesn't exist, so their messages are lost (#79 can't be diagnosed after the fact either).

Decided (Joakim, 2026-11-03): a syslog daemon, `socklog-void`, with `socklog-unix` on `/dev/log` writing svlogd-rotated `/var/log/socklog/*`; installed and enabled at provisioning, and enabled on existing units on upgrade (a dependency alone doesn't enable a service). Work is on `feature/syslog`.

Overnight test 2026-11-03 to 11-04 on stage2, with power save turned off by hand (`sudo iw dev wlan0 set power_save off`): stable for 9h43m, no disconnects in socklog. Power save is the leading suspect.

Done when power save off persists on provisioned nodes and the beacon (a wpa_supplicant/dhcpcd hook or runit oneshot, through provisioning and the package post-install), survives reconnects, and an overnight idle test after a reboot stays reachable.
