---
status: done
---

# Image build leaves files root-owned in ~/mdma-images

Moved from GitHub #20.

`just create-image` runs `sudo ./scripts/image/create-sd-card-simple.sh` for chroot and mounts, so everything under `~/mdma-images/` (xbps cache, void-mklive scripts, the `.img.xz`) ends up owned by root, and editing, unpacking or reading it needs sudo.

Done when the recipe ends with `sudo chown -R "$USER":"$USER" ~/mdma-images` after the script succeeds (the same command once by hand cleans up today's state). A cleaner fix, running only chroot and mount steps as root, is a stretch.

Done: 836590b0 (fix(image): chown ~/mdma-images at confirm-sudo entry as well as create-image exit) / justfile
