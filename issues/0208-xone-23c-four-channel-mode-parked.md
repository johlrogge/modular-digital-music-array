---
status: dropped
why: parked by Joakim.
---

# Xone:23C on Linux: 4-channel/96 kHz mode needs USB config 2 (parked)

Moved from GitHub #208.
Labels: enhancement

Parked by Joakim on 2026-12-08: one stereo pair at 48 kHz is fine for now; replugging cables at every restart for 96 kHz is too tedious.

Findings (read-only, on the dudemusic.local beta node, kernel 6.12.119): the Xone:23C (22f0:0008, bcdDevice 2.00) shows one USB configuration, UAC1, 2 in and 2 out, 48 kHz only. A public lsusb dump shows a second, UAC2 configuration (4 in and out, up to 96 kHz). A&H documents it as class compliant on macOS, with no mode selector and no relevant firmware. Linux users report config 2 appears with `usbcore old_scheme_first=Y` and/or powering the mixer first, then a udev rule selects it (`ATTR{idVendor}=="22f0", ATTR{idProduct}=="0008", ATTR{bConfigurationValue}="2"`); it has regressed across kernels (kernel bugs 217088, 217089, 219111).

If revisited: the udev rule only matches this mixer, but `old_scheme_first` affects every USB device, so never set it globally; MDMA would need to offer the channel pairs of a 4-channel sink as separate outputs. Default routing: USB 1-2 record out, 3-4 FX send (user guide p.19). Sources: A&H manual and datasheet, gists pierregermain/795102f6 and ed65a79b.

Closed without doing: parked by Joakim.
