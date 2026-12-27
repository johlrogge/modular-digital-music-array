---
status: dropped
why: untouched since Nov 2; the radio and case suspicion lives in #255.
---

# Wifi fails after a power-button restart (BCM43455 in a bad state, ASSOC-REJECT status 16)

Moved from GitHub #79.
Labels: bug

On stage (0.31.0, 2026-11-02), after a clean button shutdown and a button start, wifi never joined: wpa_supplicant saw the AP on 5240 MHz at -60 dBm, but every attempt got `CTRL-EVENT-ASSOC-REJECT bssid=00:00:00:00:00:00 status_code=16` (generated locally, the AP never answered), then `TEMP-DISABLED`. Nothing in the config had changed, and cold power cycles were fine. Reloading the driver fixed it at once: `sv down wpa_supplicant`, `modprobe -r brcmfmac_wcc brcmfmac`, `modprobe brcmfmac`, `sv up wpa_supplicant`.

Hypothesis: with the default EEPROM `POWER_OFF_ON_HALT=0` the PMIC keeps the chip powered across halt, so it never resets. brcmfmac reports every failed join as status 16, so RF trouble (#69) also fits; check the firmware-brcm80211 version (`1:20260519` breaks 2.4 GHz on BCM4345/6) and `brcmfmac.roamoff=1` / `feature_disable=0x82000`.

Fix options, most root-cause first: set `POWER_OFF_ON_HALT=1` through provisioning or mdma-admin (`rpi-eeprom-config`), checking the button still wakes the board and the service-mode tooling; reload brcmfmac once at boot before wpa_supplicant; a watchdog reloading on status 16 or `TEMP-DISABLED`. Also persist wpa_supplicant's log: it logs through `vlogger` to a syslog no node runs; give its runit log service an svlogd dir (`/var/log/wpa_supplicant`).

Done when, on stage, three or more short-press shutdowns and button starts each associate without help and the NVMe stays up. Related: #77 (power button), #72 (beacon wifi).

Closed without doing: untouched since Nov 2; the radio and case suspicion lives in #255.
