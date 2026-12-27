---
status: done
---

# NVMe drops off PCIe about a minute after boot when the wifi radio transmits

Moved from GitHub #69.
Labels: bug

On mdma-stage (Pi 5, Argon NEO 5 case, KPART512GBC2DVT, freshly provisioned by beacon 0.27.1), about 65 s after each boot: `nvme nvme0: controller is down; will reset: CSTS=0xffffffff`, read errors, 98% iowait, hung I/O, and sshd dropping connections. Not power (`vcgencmd get_throttled` 0x0, EXT5V 5.13 V).

The first fix, `nvme_core.default_ps_max_latency_us=0 pcie_aspm=off pcie_port_pm=off` in cmdline.txt (shipped in 0.28.0), was not the cause. Root cause found on 2026-11-01: the wifi radio. Radio off (`dtoverlay=disable-wifi-pi5`) is stable; radio on with PCIe forced to Gen1 (`dtparam=pciex1_gen=1`) is stable under concurrent NVMe reads and wifi; Gen2 (the default) drops within a minute. Likely 2.4 GHz TX coupling into the unshielded ribbon in the metal case. Gen1, about 250 MB/s, is ample for audio. Community reports (Pi 5 ribbon HATs, Argon NEO 5) match; neither Raspberry Pi nor Argon acknowledges it. The Pi has no PCIe hotplug, so a dropped link never comes back.

Done when provisioning writes `dtparam=pciex1_gen=1` to config.txt idempotently, anything that regenerates the boot files (mdma-admin migrate-bootfs) keeps it, a long soak test passes, and prod (mdma-johlyroger) has been checked for the same exposure before its held kernel update.

Further tests, cheapest first, from the 2026-11-02 research: AER counters and LnkSta with `iperf` over wlan0 vs idle; FFC seating and V1.3 vs V2 cables; a spacer or copper tape between FFC and shell; a different drive model; `disable-wifi-pi5` plus a USB adapter; the official M.2 HAT+. Capture on the serial console (ttyAMA0). Related: #74 (halt after cable pull), #79 (wifi after power-button restart).

Done: 6d10f477 (stage5 writes dtparam=pciex1_gen=1). The hardware root cause continues in #255.
