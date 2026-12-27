---
status: dropped
why: every node in the field boots from NVMe, which needs the right GUID.
---

# Stage 2 should detect GPT type GUID drift and correct it without wiping

Moved from GitHub #36.
Labels: enhancement

The Pi 5 NVMe boot fix (commit `896a3b1`) changes the FAT32 boot partition's type from Linux filesystem (`0FC63DAF-...`) to Microsoft Basic Data (`EBD0A0A2-B9E5-4433-87C0-68B6B72699C7`), which the firmware needs to boot from NVMe. Stage 2 skips the partition rewrite when partitions "already exist", checking only label and size, so a unit provisioned by 0.20.x keeps the wrong GUID unless `force_wipe_partitions: true`, which destroys the music library. Production can't be wiped.

Done when stage 2 sees a boot partition with the wrong type GUID and fixes it in place (`sfdisk --part-type /dev/nvme0n1 <N> EBD0A0A2-B9E5-4433-87C0-68B6B72699C7`), with `force_wipe_partitions: false`, other partitions' data bit-identical, and fresh installs unchanged. Out of scope: changing the layout without a wipe, fsck or data migration.

Closed without doing: every node in the field boots from NVMe, which needs the right GUID.
