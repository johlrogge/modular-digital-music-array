---
status: dropped
why: #194 makes Wi-Fi a side quest; it comes back from beta feedback.
---

# Beacon wifi: pick the SSID from a scan list instead of free text

Moved from GitHub #71.
Labels: enhancement

In the stage acceptance test the SSID was typed `atsral_connection` for `Astral Connection`; wpa_supplicant stayed in SCANNING with no hint, and since the PSK is salted with the SSID, the passphrase had to be entered again. The beacon runs on the target Pi with wlan0, so it can scan.

Done when the form offers visible SSIDs with band and signal, keeps free text for hidden networks, and warns when a typed SSID isn't visible. A "test connection" step before provisioning is optional. It matters for a first external user provisioning alone.

Closed without doing: #194 makes Wi-Fi a side quest; it comes back from beta feedback.
