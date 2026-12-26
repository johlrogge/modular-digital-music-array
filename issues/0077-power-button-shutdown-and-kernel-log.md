---
status: done
---

# Nodes: power button short press shuts down cleanly; kernel log persists across boots

Moved from GitHub #77.
Labels: enhancement

From #74 (hang or halt after a cable pull). On prod the power button is detected (`input: pwr_button`) but nothing handles it: no acpid, elogind or triggerhappy, so the stock `/etc/acpi/handler.sh` (`shutdown -P now`) never runs. A short press does nothing; a long press makes the PMIC cut power, leaving an unclean filesystem. And the kernel log isn't persisted (`/var/log/dmesg.log` holds only the current boot, pstore is empty), which is why #74 couldn't tell a power-off from an NVMe dropout (#69).

Done when a short press shuts every provisioned node down cleanly (new installs through stage 5, existing ones through a package update), and the kernel log survives an unclean power-off (socklog with nanoklogd, a rotated file under /var/log, and pstore/ramoops for panics).

Constraints: declare depends and INSTALL in `void-packages/srcpkgs/<pkg>/` (#75); decide whether the beacon's button should also shut down; keep log volume and NVMe writes modest (see #70).

Done: 326482ef (acpid, mdma-klog, socklog in mdma-admin).
