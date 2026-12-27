---
status: dropped
why: folded into #255, whose serial-console A/B tests on a reference unit cover the cable pull (Joakim, Ludwig 1344).
---

# Nodes hang or halt after the ethernet cable is pulled

Moved from GitHub #74.
Labels: bug

2026-11-02: Joakim moved the cable from prod (mdma-johlyroger) to stage; the music stopped, and later prod halted with the red LED. Read-only investigation: the logs stop mid-playback with no errors or shutdown, the root ext4 needed journal recovery, and the previous boot's kernel log was not persisted. Wifi was not a plausible trigger (no wpa_supplicant enabled, wlan0 down), and nothing reacts to link loss. Hardware: KINGSTON SNV3S2000G at Gen2 x1, Argon NEO 5. Joakim's hypothesis for the halt: the case's power button was held while moving the cable (a PMIC hard power-off fits the red LED).

The same evening both stage2 (0.31.0, Gen1, wifi on 2.4 GHz) and prod hung within a minute of a cable pull: solid green LED, ping answered, ssh failed at key exchange, and nothing reached the persisted logs, not even "eth0: Link is Down". This looks unlike the #69 dropout (whose NVMe LED blinks steadily), and could be a disk off the bus, I/O hung with the disk present, or a userspace freeze with only the network stack alive. A later stage2 occurrence without a pull turned out to be network loss only (the power button still shut it down cleanly), probably #79 class.

Next: on an idle healthy stage2, with a marker written to `/dev/kmsg` every few seconds, (a) press the case and connector, then (b) pull the cable, with a serial console (ttyAMA0, 115200) or netconsole capturing the kernel. Check the power button mechanically. Done when the cause is known and a cable pull no longer hangs a node. Related: #69 (NVMe drops off PCIe), #77 (power button and persistent kernel log).
