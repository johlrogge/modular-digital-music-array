#!/usr/bin/env bash
# MDMA SD Card Image Builder
# Uses void-mklive (Void Linux's official image builder) to create
# a bootable Raspberry Pi 5 SD card image with beacon pre-installed.
#
# void-mklive runs xbps-reconfigure -a after package installation,
# which executes post-install scripts (creating users, enabling services, etc.)
# correctly — unlike a manual chroot approach.
#
# Usage: sudo ./create-sd-card-simple.sh
# Output: ~/mdma-images/output/mdma-beacon-YYYYMMDD-rpi5.img.xz (under invoking user's home)

set -euo pipefail

# Must run as root
if [ "$(id -u)" -ne 0 ]; then
    echo "Error: must run as root (sudo)"
    exit 1
fi

# Configuration
MDMA_REPO="https://johlrogge.github.io/modular-digital-music-array/aarch64"
VOID_NONFREE_REPO="https://repo-default.voidlinux.org/current/aarch64/nonfree"
INVOKING_HOME=$(eval echo "~${SUDO_USER:-$(whoami)}")
WORK_DIR="${WORK_DIR:-${INVOKING_HOME}/mdma-images}"
MKLIVE_DIR="${WORK_DIR}/void-mklive"
OUTPUT_DIR="${WORK_DIR}/output"

# Local package repository (built by pkg-build-all / create-repository.sh).
# Must be an absolute path because we cd into MKLIVE_DIR before calling mkplatformfs.
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PROJECT_ROOT="$(cd "${SCRIPT_DIR}/../.." && pwd)"
LOCAL_REPO="${PROJECT_ROOT}/build/repository/aarch64"

# Step 0: Clone/update void-mklive
if [ ! -d "$MKLIVE_DIR" ]; then
    echo "Cloning void-mklive..."
    git clone --depth 1 https://github.com/void-linux/void-mklive.git "$MKLIVE_DIR"
else
    echo "Updating void-mklive..."
    # Drop our patches from earlier runs so the pull cannot conflict and the
    # patches below are applied to a pristine tree (#64).
    git -C "$MKLIVE_DIR" checkout -- .
    git -C "$MKLIVE_DIR" pull --ff-only || true
fi

# Patch: skip cloud-guest-utils install in mkimage.sh
# It tries to chroot+xbps-install in an aarch64 rootfs on x86_64 host, which fails
# without qemu-user-static. We pre-install it via mkplatformfs -p instead.
sed -i 's/run_cmd_target "xbps-install -Syr $ROOTFS cloud-guest-utils"/# [MDMA] skipped: cloud-guest-utils pre-installed via mkplatformfs/' "$MKLIVE_DIR/mkimage.sh"

# Patch: force initramfs generation for aarch64 platforms (needed for Pi 5)
# void-mklive only generates initramfs for arm* targets, but aarch64 Pi 5
# needs it because the RP1 I/O controller driver (rp1-fw.ko) is a module.
sed -i 's/\[ -z "${XBPS_TARGET_ARCH##\*arm\*}" \]/[ -z "${XBPS_TARGET_ARCH##*arm*}" ] || [ "$PLATFORM" = "rpi-aarch64" ]/' "$MKLIVE_DIR/mkplatformfs.sh"

# Patch: configure Pi 5 boot (initramfs + correct dtoverlay)
# These config.txt tweaks must be in mkimage.sh (after boot partition is mounted)
# not in the post-install hook (before boot partition is populated).
# Idempotent: skip if the patch is already present.
if ! grep -q 'initramfs initrd followkernel' "$MKLIVE_DIR/mkimage.sh"; then
    sed -i '/PARTUUID.*cmdline.txt/a\\techo "initramfs initrd followkernel" >> "${ROOTFS}/boot/config.txt"\n\tsed -i "s/^dtoverlay=vc4-kms-v3d$/dtoverlay=vc4-kms-v3d-pi5/" "${ROOTFS}/boot/config.txt"' "$MKLIVE_DIR/mkimage.sh"
fi

mkdir -p "$OUTPUT_DIR"
cd "$MKLIVE_DIR"

# Step 1: Create base rootfs (architecture-generic)
# Skip if already exists from a previous run
ROOTFS_TAR=$(ls -t void-aarch64-ROOTFS-*.tar.xz 2>/dev/null | head -1 || true)
if [ -z "$ROOTFS_TAR" ]; then
    echo "Step 1/3: Building aarch64 base rootfs..."
    ./mkrootfs.sh aarch64
    ROOTFS_TAR=$(ls -t void-aarch64-ROOTFS-*.tar.xz | head -1)
else
    echo "Step 1/3: Using cached rootfs: $ROOTFS_TAR"
fi

# Step 2: Create platform-specific rootfs with beacon
# -p adds extra packages, -r adds our custom repo
# -k runs a post-install hook script after xbps-reconfigure -a
PLATFORMFS_TAR=$(ls -t void-rpi-aarch64-PLATFORMFS-*.tar.xz 2>/dev/null | head -1 || true)

# Create post-install hook that configures beacon for first boot.
# void-mklive calls this hook with the rootfs path as $1.
HOOK_SCRIPT="${WORK_DIR}/mdma-hook.sh"
cat > "$HOOK_SCRIPT" << 'HOOKEOF'
#!/bin/bash
# Post-install hook for void-mklive mkplatformfs.sh
# Called after xbps-reconfigure -a has run inside the rootfs.
# $1 = path to the rootfs being built
ROOTFS="$1"

# Set hostname for beacon discovery
echo "welcome-to-mdma" > "${ROOTFS}/etc/hostname"

# Enable services in runit by linking into the default runsvdir.
# void-mklive creates /etc/runit/runsvdir/default for enabled services.
mkdir -p "${ROOTFS}/etc/runit/runsvdir/default"
ln -sfn /etc/sv/beacon "${ROOTFS}/etc/runit/runsvdir/default/beacon"
ln -sfn /etc/sv/dbus "${ROOTFS}/etc/runit/runsvdir/default/dbus"
ln -sfn /etc/sv/avahi-daemon "${ROOTFS}/etc/runit/runsvdir/default/avahi-daemon"
ln -sfn /etc/sv/chronyd "${ROOTFS}/etc/runit/runsvdir/default/chronyd"
# acpid handles the power key (stock handler.sh: PBTN -> shutdown -P now).
ln -sfn /etc/sv/acpid "${ROOTFS}/etc/runit/runsvdir/default/acpid"
# beacon-wifi ships a 'down' file; the beacon brings it up on demand.
ln -sfn /etc/sv/beacon-wifi "${ROOTFS}/etc/runit/runsvdir/default/beacon-wifi"
# dhcpcd manages wlan0 too (idempotent; base image may or may not enable it).
# The stock wpa_supplicant service is deliberately NOT enabled: it reads
# /etc/wpa_supplicant/wpa_supplicant.conf, and no credentials may land on the SD.
found=
for s in "${ROOTFS}"/etc/runit/runsvdir/default/dhcpcd*; do
    # -L too: the links are absolute, so they dangle on the build host
    if [ -e "$s" ] || [ -L "$s" ]; then found=1; fi
done
if [ -z "$found" ]; then
    ln -sfn /etc/sv/dhcpcd "${ROOTFS}/etc/runit/runsvdir/default/dhcpcd"
fi

echo "MDMA beacon configured for first boot"
HOOKEOF
chmod +x "$HOOK_SCRIPT"

# Verify the local repo exists and is indexed before proceeding.
if [ ! -f "${LOCAL_REPO}/aarch64-repodata" ]; then
    echo "Error: local repo not found or not indexed at ${LOCAL_REPO}"
    echo "Run 'just pkg-build-all' first (or 'just create-image' which does it automatically)."
    exit 1
fi

# Clear any stale beacon binary from the void-mklive xbps cache so the local
# freshly-built package is used instead of whatever was cached from a previous run.
rm -f "${MKLIVE_DIR}/xbps-cache/aarch64/beacon-"*.xbps "${MKLIVE_DIR}/xbps-cache/aarch64/mdma-node-profile-"*.xbps

# Invalidate a cached platformfs if the local beacon (or its node profile) package is newer than it,
# otherwise the image would ship an old beacon (e.g. without /etc/xbps.d/10-mdma.conf).
if [ -n "$PLATFORMFS_TAR" ]; then
    for pkg in "${LOCAL_REPO}"/beacon-*.xbps "${LOCAL_REPO}"/mdma-node-profile-*.xbps; do
        if [ -f "$pkg" ] && [ "$pkg" -nt "$PLATFORMFS_TAR" ]; then
            echo "Local $(basename "$pkg") is newer than cached platformfs; discarding $PLATFORMFS_TAR"
            rm -f "$PLATFORMFS_TAR"
            PLATFORMFS_TAR=""
            break
        fi
    done
fi

if [ -z "$PLATFORMFS_TAR" ]; then
    echo "Step 2/3: Building platform rootfs with beacon..."
    echo "  Local repo : ${LOCAL_REPO}"
    echo "  Remote repo: ${MDMA_REPO}"
    # NOTE: -r flags are PREPENDED inside mkplatformfs.sh (see line 87:
    # `XBPS_REPOSITORY="--repository=$OPTARG $XBPS_REPOSITORY"`), so the
    # FIRST -r passed becomes the LAST in the resulting xbps-install
    # command, and vice versa. We want xbps to prefer LOCAL_REPO over
    # MDMA_REPO (CI's published packages) when both have the same version
    # — local builds with in-flight fixes must win over the published ones.
    # So we pass them in REVERSE of desired final order:
    ./mkplatformfs.sh \
        -p "beacon dbus avahi cloud-guest-utils rpi5-kernel dracut uboot-mkimage rpi-eeprom void-repo-nonfree chrony wpa_supplicant dhcpcd acpid iw wireless-regdb rpi-firmware" \
        -r "$VOID_NONFREE_REPO" \
        -r "$MDMA_REPO" \
        -r "$LOCAL_REPO" \
        -k "$HOOK_SCRIPT" \
        rpi-aarch64 \
        "$ROOTFS_TAR"
    PLATFORMFS_TAR=$(ls -t void-rpi-aarch64-PLATFORMFS-*.tar.xz | head -1)
else
    echo "Step 2/3: Using cached platformfs: $PLATFORMFS_TAR"
fi

# The beacon package must ship the xbps repo conf; fail loudly if it does not.
# Do not use grep -q here: it exits at the first match, tar dies of SIGPIPE,
# and pipefail then fails the pipeline even though the file is present.
if ! tar -tJf "$PLATFORMFS_TAR" | grep 'etc/xbps.d/10-mdma.conf' >/dev/null; then
    echo "Error: $PLATFORMFS_TAR does not contain etc/xbps.d/10-mdma.conf"
    echo "The beacon package installed into the platformfs is missing the repo conf."
    echo "Rebuild packages ('just pkg-build-all') and delete the cached platformfs tarball."
    exit 1
fi

# The beacon refuses to provision without a node profile (ADR-071); mdma-node-profile, a
# dependency of beacon, ships MDMA's. Same grep rule as above.
if ! tar -tJf "$PLATFORMFS_TAR" | grep -E 'usr/share/beacon/profiles\.d/[^/]+\.toml$' >/dev/null; then
    echo "Error: $PLATFORMFS_TAR has no node profile in usr/share/beacon/profiles.d/"
    echo "The beacon could not provision anything. Is mdma-node-profile in the repository?"
    echo "Rebuild packages ('just pkg-build-all') and delete the cached platformfs tarball."
    exit 1
fi

# Step 3: Create bootable disk image
# IMGSIZE bumped from upstream default 900MiB. The MDMA beacon image's package
# set (rpi-eeprom + its toolchain deps: binutils, python3, perl, dtc, rpi-utils,
# void-repo-nonfree) exceeds the 643MiB rootfs partition that 900MiB allocates.
# 2GiB gives ~1.7GiB rootfs after the 256MiB boot partition — plenty of headroom.
echo "Step 3/3: Creating bootable SD card image..."
./mkimage.sh -s 2G "$PLATFORMFS_TAR"

# Move and rename output
MKLIVE_OUTPUT=$(ls -t void-rpi-aarch64-*.img.xz 2>/dev/null | head -1 || true)
FINAL_OUTPUT="${OUTPUT_DIR}/mdma-beacon-$(date +%Y%m%d)-rpi5.img.xz"

if [ -n "$MKLIVE_OUTPUT" ]; then
    mv "$MKLIVE_OUTPUT" "$FINAL_OUTPUT"
    chmod 644 "$FINAL_OUTPUT"
else
    echo "Error: could not find output image from mkimage.sh"
    exit 1
fi

echo ""
echo "========================================"
echo "  MDMA SD Card Image Ready!"
echo "========================================"
echo "Image: $FINAL_OUTPUT"
ls -lh "$FINAL_OUTPUT"
echo ""
echo "Flash with:"
echo "  xzcat $FINAL_OUTPUT | sudo dd of=/dev/sdX bs=4M status=progress conv=fsync"
echo ""
echo "Then:"
echo "  1. Insert SD card into Raspberry Pi 5"
echo "  2. Boot the Pi"
echo "  3. Browse to http://welcome-to-mdma.local"
