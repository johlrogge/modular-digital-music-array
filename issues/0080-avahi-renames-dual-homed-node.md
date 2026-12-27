---
status: open
roadmap: reliability
---

# avahi renames a node to <host>-2 after reboot when ethernet and wifi share a subnet

Moved from GitHub #80.
Labels: bug

After a power-button restart mdma-stage announced itself as `mdma-stage-2.local` and `mdma-stage.local` stopped resolving, breaking the CLI, ssh and the web UI until `sv restart avahi-daemon`. eth0 and wlan0 were on the same /24 with a stock `avahi-daemon.conf`; provisioning produces exactly that whenever a user gives wifi credentials and plugs in a cable. A dual-homed stage2 resolves to either address, depending on which A record wins. avahi has no persistent log, so the conflict wasn't captured. Suspects: the node hearing itself on the other interface, or a peer's stale cache after reboot.

Done when a node keeps its configured `.local` name across reboots with ethernet, wifi or both, ideally preferring the ethernet address. `allow-interfaces=eth0` alone would break wifi-only nodes, so a fix must handle failover. Related: #73 (CLI discovery), #41 (wifi support).
