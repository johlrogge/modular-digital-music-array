---
status: done
---

# Beacon: reuse the installed system's wifi credentials when there is no ethernet

Moved from GitHub #72.
Labels: enhancement

A wifi-only unit that boots the beacon (service mode, recovery from the SD, a boot-order mistake) was unreachable, since the beacon had no wifi credentials.

The change: with no ethernet link, the beacon mounts the installed root read-only, copies `/etc/wpa_supplicant/wpa_supplicant.conf` (with `country=` and `freq_list`) to volatile storage, and starts wpa_supplicant and dhcpcd on wlan0. Never write to the NVMe or touch `/music`, never log or show the PSK, ethernet keeps priority, and without an installed config it behaves as before.

Verified on stage with 0.30.0 (2026-11-02, comment): the page showed "wifi from installed system", the route went via wlan0, the root was mounted ro and unmounted, `/run/beacon/wifi` is 0700 with the conf 0600, no PSK found in logs, chrony synced, and with ethernet linked nothing was mounted.

Left to do: log each `network_fallback` step at info level (ethernet wait, mount, copy, sv up), not only the summary. Later, not in scope: credentials on the beacon SD for an unreadable NVMe, and an access-point fallback. Related: #71 (SSID scan list), #75 (packaging dropped beacon-wifi), #76 (self-update leaves `uu`).

Done: 210dbb1e, verified on stage. network_fallback now logs its steps at info.
