# Package Building and Distribution

## Philosophy: Deploy First

Code should run on live units within minutes of being written. This requires:
- Automated package builds on git push
- Minimal manual intervention
- Fast distribution to all units
- Safe rollback if issues arise

## Package Scope

**Void Packages contain:**
- MDMA application binaries (Rust executables)
- Runtime dependencies
- runit service definitions
- Application configuration templates
- INSTALL/REMOVE scripts for service setup (users, directories, supervise symlinks, service enabling)

## Void Package Structure

MDMA builds Void packages with `xbps-create`, not `xbps-src`. Binaries are
cross-compiled ahead of time with `cargo-zigbuild`; `xbps-src` is not part of
the pipeline. `void-packages/srcpkgs/<pkg>/` is the **single source of truth**
for everything in a package except the binary and the version (which comes from
`Cargo.toml`):

```
void-packages/srcpkgs/mdma-bandcamp/
├── template                 # metadata only (see below)
├── INSTALL                  # copied verbatim into the package (when present)
├── REMOVE                   # copied verbatim (when present)
└── files/
    ├── mdma-bandcamp/       # a runit service dir: any files/<d>/ with a `run`
    │   ├── run              #   -> etc/sv/<d>/ (down, finish, log/run preserved)
    │   └── log/run          #   optional; generated (svlogd) when absent
    └── rootfs/              # copied verbatim into the package root
        └── etc/mdma/bandcamp.conf.example
```

`scripts/package/create-<x>-package.sh` are 3-line wrappers that pass
`--srcpkg void-packages/srcpkgs/<pkg> --bin <binary>` to
`scripts/package/create-service-package.sh`, which assembles the package.
Never add package metadata (deps, description, extra files, INSTALL snippets)
to a wrapper or the script; change the srcpkg instead.

### template (metadata only)

The template is sourced by the packaging script; nothing in it builds anything.
Only these fields are read: `depends` (bare names are normalised to `name>=0`),
`short_desc`, `conf_files` (absolute paths xbps keeps on upgrade; each must exist
under `files/rootfs/`), `tags` (one space-separated string; `mdma-plugin` marks an
optional package, see below). Empty directories cannot be packaged (xbps-create skips
them); create them in INSTALL. `version=` is not used for the package version; it
is asserted equal to `Cargo.toml` by `verify-packages.sh`.

```bash
pkgname=mdma-playback
version=0.29.0
revision=1
archs="aarch64"
depends="pipewire wireplumber libspa-alsa alsa-pipewire mdma-audio"
short_desc="MDMA audio playback server"
maintainer="Your Name <your@email>"
license="MIT"
homepage="https://github.com/johlrogge/modular-digital-music-array"
```

### Optional plugins (`tags="mdma-plugin"`)

`mdma-usb` (source `usb`, ADR-039) is the first plugin. It is built and published like every
package (`just pkg-usb`, part of `pkg-build-all`; `verify-packages.sh` checks its tags too),
but provisioning installs it only when it is checked in the beacon form (it is an unchecked
optional package of `mdma-node-profile`'s `mdma.toml`, ADR-071). It depends on
`mdma-library`. Its INSTALL only creates `/metadata/layers/recordings/`, `/metadata/usb/` and
`/music/recordings/` (owner `mdma`) when missing; it never deletes or changes anything that
exists, and there is no REMOVE script (recordings and the registry are user data).

The Updates page lists, under "Optional plugins", the packages the synced index tags
`mdma-plugin` that are not installed, each with an Install button
(`GET /api/plugins`, `POST /api/plugins/{name}/install`, answering 202; progress through the
same `GET /api/update-status`). The list is as fresh as the last "Check for updates" (it
never syncs). The helper runs
`sudo -n /usr/libexec/mdma/mdma-pkg install-plugin <name>` and checks itself that the name is
valid and that `xbps-query -R --property tags <name>` has `mdma-plugin` as a whole word
(otherwise exit 2). It runs detached under the same lock, status and log as update-all. Do not
install a plugin by hand over SSH; use the page.

### INSTALL / REMOVE

Plain `/bin/sh` scripts (`$1` = `post`/..., `$4` = `yes` on upgrade). Each
service's INSTALL contains its own boilerplate (log dir, `/var/service` enable
symlink, restart on upgrade only if running) plus service-specific work (mdma
user, `mkdir`/`chown`, PipeWire/WirePlumber drop-ins, conf seeding). There are no
generated or merged snippets: what is in the srcpkg is what is shipped.

### runit Service Definition

Location: `srcpkgs/mdma-playback/files/mdma-playback/run` (made 0755 in the package)

```bash
#!/bin/sh
exec 2>&1
exec chpst -u mdma:mdma /usr/bin/mdma-playback
```

### Verification

- `just pkg-verify-static` (`scripts/ci/verify-packages.sh --static`): no build
  needed; checks declarations are well-formed, template version == `Cargo.toml`,
  every service dir has a `run`. Runs in the CI `test` job.
- `just pkg-verify [--require-all]`: after a build, checks each
  `build/packages/*.aarch64.xbps` against its srcpkg (service dir files and
  modes, INSTALL/REMOVE byte-identical, `run_depends`, `conf_files`, rootfs
  files, versions). Runs in CI after "Build packages" and before signing, and in
  `just ci-simulate`.

## GitHub Actions Build Pipeline

### Workflow File: `.github/workflows/build-packages.yml`

```yaml
name: Build MDMA Packages

on:
  push:
    branches: [main]
    tags: ['v*']
  pull_request:

jobs:
  build:
    runs-on: ubuntu-latest
    
    steps:
      - name: Checkout MDMA
        uses: actions/checkout@v4
        with:
          path: mdma
      
      - name: Checkout void-packages
        uses: actions/checkout@v4
        with:
          repository: void-linux/void-packages
          path: void-packages
      
      - name: Cross-compile binaries (cargo-zigbuild)
        run: |
          cargo polylith cargo --profile dev zigbuild --release \
            --target aarch64-unknown-linux-gnu.2.38 --bin mdma-common
          cargo polylith cargo --profile dev zigbuild --release \
            --target aarch64-unknown-linux-gnu.2.38 --bin mdma-909
          cargo polylith cargo --profile dev zigbuild --release \
            --target aarch64-unknown-linux-gnu.2.38 --bin mdma-101
          cargo polylith cargo --profile dev zigbuild --release \
            --target aarch64-unknown-linux-gnu.2.38 --bin mdma-303

      - name: Build packages (xbps-create)
        run: |
          ./scripts/package/create-common-package.sh
          ./scripts/package/create-909-package.sh
          ./scripts/package/create-101-package.sh
          ./scripts/package/create-303-package.sh
      
      - name: Collect packages
        run: |
          mkdir -p packages
          cp void-packages/hostdir/binpkgs/*.xbps packages/
      
      - name: Upload to GitHub Releases
        if: startsWith(github.ref, 'refs/tags/')
        uses: softprops/action-gh-release@v1
        with:
          files: packages/*.xbps
          token: ${{ secrets.GITHUB_TOKEN }}
      
      - name: Upload artifacts
        uses: actions/upload-artifact@v4
        with:
          name: mdma-packages
          path: packages/*.xbps
```

## Package Distribution Strategies

### Option 1: GitHub Releases (Simple)

**Pros:**
- No infrastructure needed
- Automatic versioning
- Easy to access from anywhere

**Cons:**
- Requires GitHub API for updates
- Not a "real" xbps repository
- Manual download and install

**Unit update process:**
```bash
# On MDMA unit
curl -LO https://github.com/user/mdma/releases/latest/download/mdma-909-0.1.0_1.aarch64.xbps
xbps-install -y mdma-909-0.1.0_1.aarch64.xbps
```

### Option 2: Local xbps Repository (Recommended)

**Pros:**
- Native xbps workflow (`xbps-install -Su`)
- Fast on local network
- Supports dependency resolution
- Can host on any HTTP server

**Cons:**
- Requires hosting infrastructure
- Repository maintenance needed

**Setup:**

1. **Create repository structure** (on dev machine or server):
```bash
mkdir -p /srv/mdma-repo/aarch64
```

2. **Copy packages to repository**:
```bash
cp void-packages/hostdir/binpkgs/*.xbps /srv/mdma-repo/aarch64/
```

3. **Generate repository index**:
```bash
cd /srv/mdma-repo
xbps-rindex -a aarch64/*.xbps
```

4. **Serve repository**:

Simple HTTP server:
```bash
cd /srv/mdma-repo
python3 -m http.server 8080
```

Or nginx configuration:
```nginx
server {
    listen 80;
    server_name repo.mdma.local;
    root /srv/mdma-repo;
    autoindex on;
}
```

5. **Configure units to use repository**:

Create `/etc/xbps.d/mdma-repo.conf`:
```
repository=http://repo.mdma.local/aarch64
```

6. **Update units**:
```bash
xbps-install -Su
```

### Option 3: GitHub Pages Repository (Hybrid)

**Pros:**
- Free hosting
- HTTPS by default
- Git-based updates
- No server maintenance

**Cons:**
- Public (unless private repo)
- Size limits (1GB recommended)

**Setup:**

1. **Create `gh-pages` branch in MDMA repo**
2. **GitHub Actions workflow** to publish packages:

```yaml
- name: Setup repository
  run: |
    mkdir -p gh-pages/aarch64
    cp packages/*.xbps gh-pages/aarch64/
    cd gh-pages
    xbps-rindex -a aarch64/*.xbps

- name: Deploy to GitHub Pages
  uses: peaceiris/actions-gh-pages@v3
  with:
    github_token: ${{ secrets.GITHUB_TOKEN }}
    publish_dir: ./gh-pages
```

3. **Configure units**:
```
repository=https://johlrogge.github.io/modular-digital-music-array/aarch64
```

## Update Workflow

### Official Update (Console Updates Page)

Always use the official tools unless they are broken. Every deploy, stage2 or prod, is a
rehearsal of the release process; a failure or rough edge in the official path is a finding
(file an issue, don't paper over it).

Through the console (Settings > Updates), or the same routes on the node (port 80, no base
path; python3 `urllib`, no curl on the Pi):

- `POST /check-updates`: sync, then list updates, filtered to `mdma-*` and `beacon`. A failed
  sync or listing is a 500 `{"error": ...}`, never "no updates".
- `POST /update-all`: no input. The helper lists the installed `mdma-*` packages and
  `beacon`, updates `xbps` first, then all of them in one transaction (ADR-004). Answers 202
  once started; it runs detached (own session). A second request while one runs is refused
  ("an update is already running", helper exit 3). Each package's INSTALL script restarts its
  own service; the console does not. There is no per-package update and no "console last":
  the console restarts mid-transaction, and the page polls until the status says how it went.
- `GET /api/packages`: installed versions and pending updates.
- `GET /api/update-status`: `{state: running|ok|failed, code, log_tail}` of the last update,
  from `/var/log/mdma-update/all.status` (`running`, then the exit code) and `all.log`.

Privilege: the console (user `mdma`) runs only
`sudo -n /usr/libexec/mdma/mdma-pkg sync|list-updates|update-all|install-plugin <name>`; only
`install-plugin` takes input (one plugin package name, which the helper validates itself). The helper and `/etc/sudoers.d/mdma-console` (0440) ship in the mdma-console package;
nothing is set up by hand.

One-time bootstrap: a Pi on 0.43.0 or older cannot update its console through the page (no
sudo, no helper). Install the released mdma-console from the official repo with `xbps-install`
(as admin), recorded as a workaround because the old console can't update itself. Never copy
binaries or files by hand.

Breaking-protocol releases need all `mdma-*` packages updated together before judging health.
develop builds go to stage2 via the `just deploy-*` recipes (the dev loop), not this path.
See RELEASING.md step 10.

Verify read-only over SSH:

```bash
xbps-query -l | grep mdma
sudo sv status /var/service/mdma-*
```

### Fallback and Rollback (Joakim's OK, record as workaround)

Only when the official path is broken: stop, report, file an issue first. With Joakim's OK:

```bash
# Manual update (fallback)
xbps-install -S
xbps-install -u mdma-library          # per package, console last
sv restart mdma-library

# Downgrade a package (rollback; there is no official rollback yet, worth an issue)
xbps-install -f mdma-playback-0.7.0_1
```

## Health Check Implementation

**mdma-health-check script**:

```bash
#!/bin/bash

EXIT_CODE=0

echo "🔍 MDMA Health Check"
echo "===================="

# Check audio devices
if aplay -l | grep -q "card"; then
    echo "✓ Audio devices detected"
else
    echo "✗ No audio devices found"
    EXIT_CODE=1
fi

# Check mounts
for mount in /music /metadata /cdj-export; do
    if mountpoint -q "$mount" 2>/dev/null; then
        echo "✓ $mount mounted"
    elif [ -d "$mount" ]; then
        echo "⚠ $mount exists but not mounted"
    fi
done

# Check services
for svc in mdma-909 avahi-daemon; do
    if sv status "$svc" >/dev/null 2>&1; then
        echo "✓ $svc running"
    else
        echo "✗ $svc not running"
        EXIT_CODE=1
    fi
done

# Check NFS export (909 only)
if [ -f /etc/exports ]; then
    if systemctl is-active nfs-server >/dev/null 2>&1; then
        echo "✓ NFS export active"
    else
        echo "✗ NFS export not active"
        EXIT_CODE=1
    fi
fi

# Check network
if avahi-browse -t _workstation._tcp | grep -q mdma; then
    echo "✓ mDNS beacon broadcasting"
else
    echo "✗ mDNS beacon not broadcasting"
    EXIT_CODE=1
fi

echo "===================="
if [ $EXIT_CODE -eq 0 ]; then
    echo "✅ All checks passed"
else
    echo "❌ Some checks failed"
fi

exit $EXIT_CODE
```

## xbps Command Reference

### Package Management

| Command | Purpose |
|---------|---------|
| `xbps-install -S` | Sync repository index |
| `xbps-install -Su` | Sync and upgrade all packages |
| `xbps-install -Suy` | Sync, upgrade, and auto-confirm |
| `xbps-install <pkg>` | Install a package |
| `xbps-install -f <pkg>` | Force reinstall (for downgrades) |
| `xbps-query -l` | List installed packages |
| `xbps-query -Rs <pattern>` | Search remote repository |
| `xbps-query -S <pkg>` | Show package details |
| `xbps-remove <pkg>` | Remove a package |
| `xbps-remove -o` | Remove orphaned dependencies |
| `xbps-rindex -a <dir>/*.xbps` | Add packages to repository index |
| `xbps-rindex --sign` | Sign repository |
| `xbps-rindex --sign-pkg` | Sign individual package |
| `xbps-pkgdb -a` | Repair package database |

### Repository Configuration on Pi

Repository sources live in `/etc/xbps.d/`:

```bash
# Official Void repo (default)
/etc/xbps.d/00-repository-main.conf
# Content: repository=https://repo-default.voidlinux.org/current/aarch64

# MDMA package repo
/etc/xbps.d/10-mdma.conf
# Content: repository=https://johlrogge.github.io/modular-digital-music-array/aarch64
```

### Troubleshooting xbps

**Stale cache:** `xbps-install -S` to force re-sync
**Signature errors:** Ensure signing key matches between CI and Pi repo config
**Dependency conflicts:** `xbps-pkgdb -a` to repair, then `xbps-install -Su`
**Locked database:** `rm /var/db/xbps/.*.lock` (only if no xbps process running)

## Development Workflow

### Local Development → Live Deployment

1. **Write code** in Rust workspace
2. **Test locally** on development machine
3. **Commit and push** to main branch
4. **GitHub Actions** builds packages automatically
5. **Packages published** to repository (GitHub Pages or local)
6. **Apply update** through the console Updates page (RELEASING.md step 10)
7. **Verify** read-only over SSH (`xbps-query -l | grep mdma`, `sv status`)

Time from git push to running on live units: **2-5 minutes**

### Emergency Hotfix Workflow

1. Create hotfix branch
2. Apply fix
3. Tag with version (e.g., `v0.1.1`)
4. Push tag → triggers build
5. Update the unit through the console Updates page (RELEASING.md step 10)
6. Verify fix applied

Time to live: **<60 seconds** after package built

## Monitoring Updates

### Update Check

Updates are checked from the console Updates page ("Check for updates"). There is no cron job or notifier script.

### Update Notification (idea, not built)

Units can broadcast update availability via mDNS TXT records:

```bash
# Set TXT record when update available
avahi-set-host-name-alias "mdma-909-studio-update-available"
```

Discovery script on dev machine detects this and notifies user.

## Best Practices

1. **Updates can stop playback** - Check what is playing and ask first
2. **No snapshots, no official rollback yet** - see RELEASING.md Troubleshooting
3. **Run health checks after update** - Verify system stable
4. **Test on one unit first** - Don't update entire fleet simultaneously
5. **Keep local package cache** - Fast rollback if needed
6. **Version everything** - Git tags drive package versions
7. **Automate but don't auto-apply** - Require manual trigger or approval
