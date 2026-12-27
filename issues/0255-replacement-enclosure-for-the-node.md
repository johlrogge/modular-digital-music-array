---
status: open
roadmap: reliability
---

# Replacement enclosure for the node

Moved from GitHub #255.

The Argon NEO 5 M.2 case has problems and may be a root cause of the Wi-Fi and NVMe instability (#69, #74). A replacement should be:

- fanless;
- with the SD slot reachable (no NVMe ribbon over it; the beacon boots from SD);
- with room for a Pimoroni HyperPixel 4.0, 4.0 Square or 2.1 Round touch screen (they take most of the 40-pin header: check conflicts with the DAC connection, and Pi 5 support per model);
- with working Wi-Fi next to the NVMe (a metal case, onboard Wi-Fi and a ribbon NVMe together are unstable).

Consider CM5 carrier boards with an onboard M.2 slot and a u.FL external antenna (#82). Done when a reference unit has been bought, passed the serial-console A/B tests, and an enclosure is chosen.
