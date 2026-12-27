---
status: open
roadmap: onboarding
---

# Beacon: fall back to public DNS when the DHCP resolver doesn't answer

Moved from GitHub #68.
Labels: bug

On mdma-stage (beacon SD, 2026-10-29) the router at 192.168.0.1 answered ping but not DNS. chronyd (`pool pool.ntp.org`) found no sources, the clock stayed at 1970 (the Pi 5 has no RTC battery), the self-update failed with `Transient resolver failure`, and TLS to the repos would fail next. A first user's network could look the same. Workaround on stage: `/etc/resolv.conf.tail` with `nameserver 1.1.1.1` and `nameserver 9.9.9.9`, which dhcpcd appends on each rewrite.

Also (comment, beacon 0.28.0, 2026-11-01): the startup `chronyc waitsync` runs before chronyd is up; try 1 gets `506 Cannot talk to daemon`, the rest see refid 0000, and it gives up after about 3 s with "proceeding anyway", so the clock gate does nothing even when DNS works.

Done when:

- the beacon image or package ships a fallback `/etc/resolv.conf.tail`, and chrony has IP-based fallback servers;
- the beacon run script waits for chronyd (`sv check chronyd`) and waitsync has a real timeout, ending in sync or a clear "no time sync" state in the UI;
- the UI says "no DNS" or "clock not synced" rather than failing later in xbps;
- it's decided whether provisioned nodes need the same fallback (dhcpcd in stage5_configure).

Untidy, harmless: `/boot/pieeprom.upd` remains after `rpi-eeprom-config --apply` and a reboot.
