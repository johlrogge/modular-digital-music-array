---
status: dropped
why: duplicate of #255, which includes CM5 carriers.
---

# Hardware: evaluate CM5 with a carrier board as the reference platform

Moved from GitHub #82.
Labels: enhancement

The Pi 5 in an Argon NEO 5 M.2 case is unstable with the onboard wifi active (#69, NVMe drops off PCIe; #74, hang after a cable pull): a ribbon NVMe beside the trace antenna in a metal case. The ribbon also covers the microSD slot, and any NVMe base under a Pi 5 will, since PCIe and SD share an edge.

Requirements: fanless; NVMe in an M.2 slot on the carrier, no ribbon; a reachable SD slot or eMMC, USB or network boot for the beacon; wifi working with NVMe present, ideally a CM5 wireless variant with a u.FL antenna; room for a touch screen (Pimoroni HyperPixel 4.0, 4.0 Square or 2.1 Round over DPI, which needs the full 40-pin header, or DSI); a DAC (USB or I2S) that doesn't clash with the display; ethernet, PoE nice to have.

Done when candidate carriers (the official CM5 IO Board and third-party boards with M.2 and a fanless case) are compared on price, availability and case; the impact on MDMA is listed (beacon boot path, stage2/stage5 assumptions on device names, `config.txt` and `BOOT_ORDER`, `pciex1_gen` and cmdline workarounds, Void's `rpi-kernel` on CM5); and a reference unit has passed the NEO 5's serial-console A/B tests: 2.4 GHz wifi with sustained NVMe writes, an ethernet pull, and wifi association after boot (#79).

Closed without doing: duplicate of #255, which includes CM5 carriers.
