---
status: done
---

# Wifi: credentials at provisioning, ethernet primary with wifi fallback

Moved from GitHub #41.
Labels: enhancement

Many users can't run a cable to their stereo. Joakim wants both at once: ethernet when it's plugged in, wifi otherwise. On Void that's wpa_supplicant plus dhcpcd as runit services; dhcpcd's route metrics already prefer wired. Connections on the lost interface break; mDNS re-announces on the other.

Phase 1, provisioning still over ethernet:

- optional SSID and password in the beacon form; `ProvisionConfig` carries them;
- stage 5 writes `/etc/wpa_supplicant/wpa_supplicant-wlan0.conf` (a hashed PSK if cheap), enables wpa_supplicant and makes dhcpcd cover wlan0;
- the beacon image includes wpa_supplicant (`scripts/image/create-sd-card-simple.sh`).

Done when a Pi provisioned with wifi routes over eth0 with the cable in, is found over mDNS with console and gateway reachable when it's pulled, and prefers eth0 again when it's replugged.

Phase 2, provisioning without ethernet through an access point (`welcome-to-mdma`, hostapd), is a separate issue later. Wifi changes after provisioning belong on the console's admin page.

Done: 5fe26349 (phase 1). Phase 2 was declared a separate issue.
