# MDMA Release Process

This document describes the release workflow for MDMA, including feature development,
regular releases, and hotfixes.

---

## Versioning Rules

MDMA uses [Semantic Versioning](https://semver.org/):

| Increment | When |
|-----------|------|
| **Major** | Breaking changes to IPC protocols or public APIs |
| **Minor** | New user-facing features, new CLI commands, new services |
| **Patch** | Bug fixes, performance improvements, internal refactors |

### Where versions live

- **Workspace version** — `[package] version` in root `Cargo.toml` (since cargo-polylith 0.10.0,
  workspace package metadata lives here, not in `Polylith.toml [workspace.package]`). Applies to
  all packages that use `version.workspace = true`. Bump this on every release.
- **Independently versioned packages** — `bases/*/Cargo.toml` entries that have a hardcoded
  `version = "x.y.z"` (not `version.workspace = true`) must be bumped individually based on
  what changed in that package.
- **xbps templates** — `void-packages/srcpkgs/*/template` each has its own `version=` field.
  This must match the corresponding `Cargo.toml` version (workspace or independent). The built
  package version comes from `Cargo.toml`; `version=` is only checked against it
  (`just pkg-verify-static`, also run in the CI `test` job, fails on a mismatch).
- **Everything else about a package** (depends, short_desc, conf_files, INSTALL/REMOVE, service
  dirs, rootfs files) lives only in `void-packages/srcpkgs/<pkg>/`. The
  `scripts/package/create-*-package.sh` wrappers carry no package metadata.
- **Package revision** — reset `revision=1` whenever `version=` is bumped. Increment revision
  (e.g., `_2`) when the template changes but the code version does not (e.g., fixing a run
  script or INSTALL hook).


---

## Feature Workflow

Normal development happens on feature branches off `develop`.

```bash
git flow feature start <name>
git flow feature finish <name>
```

The coordinator follows this document and dispatches agents in this order for each feature:

1. **glenn-c** — validate the feature aligns with the roadmap and product vision
2. **minion** — implement and commit the feature in its own worktree, once `just check`,
   `just test` and `just lint` pass
3. **reviewer** — read the diff before the merge: duplication, fragility, missed reuse
4. If reviewer finds issues → **minion** to fix, review again until it says merge

Agents never push. Joakim pushes develop:
```bash
git push github develop
```

---

## Release Checklist

### 1. Start the release branch

```bash
git flow release start <version>
```

### 2. Bump the workspace version

Edit root `Cargo.toml` (since cargo-polylith 0.10.0, workspace package metadata lives here, not in `Polylith.toml`):

```toml
[package]
version = "<new-version>"
```

### 3. Bump independently versioned packages

For each `bases/*/Cargo.toml` and any component with a hardcoded `version = "x.y.z"`,
bump the version individually based on what changed in that package. Only packages using
`version.workspace = true` inherit the workspace version automatically.

### 4. Bump xbps template versions

Update `version=` in each template under `void-packages/srcpkgs/*/template`. The value
must match the corresponding `Cargo.toml` version. Reset `revision=1` on every version bump.
The beacon depends on `mdma-node-profile>=<version>_<revision>`: set that minimum in `void-packages/srcpkgs/beacon/template` to the new `mdma-node-profile` version with `_1` (and bump it again with any later profile revision). `just pkg-verify-static` fails when it is not the profile package's current version and revision.
Run `just pkg-verify-static` to check all templates against `Cargo.toml`.

Packages to check:

```
void-packages/srcpkgs/beacon/template
void-packages/srcpkgs/mdma-library/template
void-packages/srcpkgs/mdma-audio/template
void-packages/srcpkgs/mdma-capture/template
void-packages/srcpkgs/mdma-playback/template
void-packages/srcpkgs/mdma-gateway/template
void-packages/srcpkgs/mdma-bandcamp/template
void-packages/srcpkgs/mdma-console/template
void-packages/srcpkgs/mdma-acid/template
void-packages/srcpkgs/mdma-admin/template
void-packages/srcpkgs/mdma-usb/template
```

`mdma-usb` is an optional plugin (`tags="mdma-plugin"`): provisioning does not install it, and
the Updates page offers it under "Optional plugins". Once installed, Update all updates it like
the others.

### 5. Update documentation

Dispatch a **minion** to update all README.md files with the new version.

### 6. Commit the version bumps

The minion commits the version bumps and README updates with the message:

```
chore(release): bump to <version>
```

### 7. Finish the release

Only after Joakim's OK on Ludwig's page. Releases, hotfixes and features go through git flow, never hand-made merges or tags.

```bash
git flow release finish -m "<tag annotation>" <version>
```

The tag annotation summarises what the release contains. This merges to `master` and
`develop` and creates the tag.

### 8. Push everything

Agents never push: Joakim runs this.

```bash
git push github master develop vX.Y.Z
```

Push the named tag rather than `--tags`: GitHub does not create workflow events when
more than 3 refs are pushed at once, and the tag event is what creates the release.

### 9. CI builds and publishes

The `v*` tag push starts its own workflow run, which builds the CLI tarballs
(macOS arm64, portable Linux x86_64), writes `SHA256SUMS`, and creates or updates the
GitHub release for the tag (`gh release`, `GITHUB_TOKEN`). Check that the release has
`mdma-macos-arm64.tar.gz`, `mdma-linux-x86_64.tar.gz` and `SHA256SUMS`. If the job
fails, re-run it; assets are uploaded with `--clobber`. Both CLI builds (macOS and the
portable Linux build with its `/nix` and Debian 11 checks) run only on tag runs, so a
macOS-only compile error or a portability break first shows up here.

**The tag run does not run the tests; it publishes only after master's tests pass for the
same commit.** The master push run tests that commit (git flow puts the tag on the master
merge commit). The `release` job's first step, "Wait for master's tests on this commit",
polls the GitHub API every 30 s for the master push run of `build-and-package.yml` with
the tag's commit SHA and waits for its `test` job:

- `test` succeeded: the release is published.
- `test` failed or was cancelled: the release job fails and nothing is published.
- no master run for the SHA within 10 min (master not pushed, or pushed in a separate push
  that GitHub dropped), or `test` not finished within 60 min: the release job fails.

In every failure case: get master's `test` job green for that commit (fix it, or re-run
the failed job in the master run), then re-run the failed `release` job in the tag run
(Actions → the tag's run → Re-run failed jobs). The tarball artifacts stay attached
to the tag run, so a re-run only waits on master and publishes.

Publishing by hand (reference only; only when master's `test` is green for the tagged
commit and the tag run cannot be re-run): download the `release-macos-arm64` and
`release-linux-x86_64` artifacts from the tag run, write `SHA256SUMS` next to the
tarballs (`sha256sum mdma-macos-arm64.tar.gz mdma-linux-x86_64.tar.gz > SHA256SUMS`),
then `gh release create vX.Y.Z --verify-tag --title vX.Y.Z --generate-notes` with the
three files (add `--prerelease` for a tag containing `-`; for an existing release use
`gh release upload vX.Y.Z --clobber` instead). Hosted macOS runners are
scarce: if `build-macos` is cancelled with "not acquired by Runner of type hosted",
re-run the failed jobs. `scripts/install-mdma.sh`
installs from the latest release. A tag containing `-` (for example `v0.39.0-rc.1`)
is published as a prerelease. On a tag run CI also checks that `mdma --version`
equals `Version: <tag without v>`.

**Installer compatibility contract.** `scripts/install-mdma.sh` is fetched two ways. The
README uses `master`, so the master version must install every published tag. The console's
Settings → System → Command line page prints a command that fetches the script from the
console's own tag (`.../v<version>/scripts/install-mdma.sh`), so the script at a tag must
accept every flag that tag's console passes (`--prefix`, `--node`). A dev deploy made before
the version bump shows the previous version, whose script lacks the new flags: bump first, or
test with the master command. Keep the asset names
`mdma-<os>-<arch>.tar.gz` (`mdma-macos-arm64`, `mdma-linux-x86_64`) plus `SHA256SUMS`
(`<sha256>  <asset>` lines), and the binaries `mdma` and `mdma-tui` at the tarball root.
If any of that changes, update the installer to handle both the old and new layout in
the same commit. The matching header is in `scripts/install-mdma.sh`.

GitHub Actions triggers on the `master` push (this run's `test` job is the one the tag
run waits for):

1. Runs tests across all workspace members (and `verify-packages.sh --static` on the srcpkgs)
2. Cross-compiles all service binaries for `aarch64-unknown-linux-gnu`
3. Builds `.xbps` packages via `just pkg-build-all` (cargo-zigbuild cross-compile,
   then `xbps-create` per service, assembled from `void-packages/srcpkgs/<pkg>/`)
4. Verifies the packages against the srcpkgs (`just pkg-verify --require-all`: service dirs,
   INSTALL/REMOVE, depends, conf_files, rootfs files, versions) and fails if the working tree
   is dirty after the build
5. Signs packages
6. Publishes to GitHub Pages package repository at:
   `https://johlrogge.github.io/modular-digital-music-array/aarch64`

Monitor the Actions run and verify it completes without errors before proceeding.

### 10. Deploy and verify on Pi

**Rule: always use the official mdma tools unless they are broken.** Every deploy, stage2 or
prod, is a rehearsal of the release process. The official update path is the console's
Updates page (Settings > Updates). Do not deploy with SSH `xbps-install` and `sv restart`:
that bypasses the path users rely on.

**Stage2 first.** Install the release on stage2 through the console Updates path as a
rehearsal, then do the same on prod. (develop builds reach stage2 through the `just deploy-*`
recipes, the dev loop, e.g. `just deploy-console mdma-stage2.local`; release packages never do.
`just deploy-*` has no default host. Production (`mdma-johlyroger.local`, alias `pi`) needs
`--production` after the host. Full rule: docs/runbook.md section 3.)

Deploy through the console, in this order:

1. Check for updates (`POST /check-updates`: sync the index, then list the updates, filtered
   to `mdma-*` and `beacon`). A failed sync or listing is an error on the page (and a 500
   `{"error": ...}` on the route), never "no updates".
2. Update all (`POST /update-all`, the page's "Update all" button; it takes no input). The
   helper lists the installed `mdma-*` packages and `beacon` itself, updates `xbps` first
   (Void requires it), then updates all of them in one transaction (ADR-004: the MDMA
   packages are deployed together). The answer (202) only says the update started: it runs
   detached, and the page polls `/api/packages` and `/api/update-status` until the status
   says how it went. A second request while one runs is refused ("an update is already
   running").
3. There is no per-package update and no "console last". The console restarts in the middle
   of the transaction (its INSTALL restarts it); the update survives that (own session, log
   file), and the page reloads when the status says `ok` and every version changed. The
   console never restarts a service itself: each package's INSTALL script restarts its own
   service on upgrade, and that is the only restart.

How it is privileged: the console runs as `mdma` and calls only
`sudo -n /usr/libexec/mdma/mdma-pkg <sync|list-updates|update-all|install-plugin NAME>`. Only
`install-plugin` takes input from the caller (one package name, which the helper validates
itself; see below). The helper and the sudoers drop-in `/etc/sudoers.d/mdma-console`
(0440) ship in the mdma-console package, so a plain package install sets everything up.

How a failure shows: the helper writes `/var/log/mdma-update/all.status` (`running`, then the
exit code) and `/var/log/mdma-update/all.log`; the console reads both without sudo and
`GET /api/update-status` returns `{state: running|ok|failed, code, log_tail}`. On `failed`
the page shows the error with the exit code and the log tail; `ok` with an unchanged version
is an error too. `running` with the helper's lock free (`/run/mdma-pkg.lock`) reads as
`failed`, "interrupted (reboot or crash)". The page keeps waiting while the console answers
(15 minutes at most), gives up after 180 s of silence, and names the log path. Opening the
page during an update resumes the wait; after a failed one it shows the error.

**One-time bootstrap.** A Pi on 0.43.0 or older runs a console that cannot update itself (no
sudo, no helper). Install the released mdma-console package from the official repo with
`xbps-install` (as admin) to get the first fixed console; record it as a workaround on
issues #154 and #155, because the old console can't update itself. Never copy binaries or
files by hand. After that, the Updates page works.

Joakim can click it. Otherwise **devops** triggers the same routes on the Pi against
`localhost` (console listens on port 80, no base path; python3 `urllib`, there is no curl on
the Pi):

```
python3 -c "import urllib.request as u; print(u.urlopen(u.Request('http://localhost/check-updates', method='POST')).status)"
python3 -c "import urllib.request as u; print(u.urlopen(u.Request('http://localhost/update-all', method='POST')).status)"
```

`GET /api/packages` lists installed versions and pending updates; `GET /api/update-status`
the last update. The page shows a summary line ("N updates available") and the error with
the log tail when an update fails.

Optional plugins (packages tagged `mdma-plugin`, today `mdma-usb`) are installed from the same
page, under "Optional plugins": `GET /api/plugins` lists the ones the synced index offers that
are not installed, and `POST /api/plugins/{name}/install` starts the install (202). It runs
through the same helper, lock, status and log as Update all; follow it with
`GET /api/update-status`. The helper refuses (exit 2) any name that is not a valid package
name or is not tagged `mdma-plugin` in the index.

Services that restart: each package's INSTALL script restarts the service named like the
package, so `mdma-library`, `mdma-audio`, `mdma-playback`, `mdma-gateway`, `mdma-bandcamp`,
`mdma-console`, `mdma-acid`, `mdma-admin`, `mdma-usb` once installed (and `beacon`) are all
covered, all in the one transaction. `mdma-klog` ships inside `mdma-admin` and is never restarted on upgrade, by
design.

Breaking-protocol releases (major bump, or an upgrade note in the changelog) need all
`mdma-*` packages updated together before judging health; mixed versions fail until the
last package is in. Update all does exactly that.

**Verify over SSH, read-only** (`ssh -4 admin@mdma-johlyroger.local` for prod, with
Joakim's OK; `ssh -4 admin@mdma-stage2.local` for stage2; run `hostname` first):

```
xbps-query -l | grep mdma
sudo sv status /var/service/mdma-*
```

Then read the service logs (read-only) for errors after the restart.

**Check on the first rehearsal with the fixed console** (watch for these; Joakim files issues):

- (a) Check for updates reports a real list or a real error, not "No updates were found",
  with the helper working through sudo (#154).
- (b) Update all completes although the console's INSTALL restarts it mid-update, and the
  page reloads on its own (#155).
- (c) Util-linux `flock` and `setsid` exist on the node (the helper refuses without them).

**If the official path is broken, or rough:** stop, report, and file an issue. A failure or
rough edge in the official path is a finding, not something to paper over. Manual
`xbps-install` and `sv restart` only with Joakim's OK, and record it as a workaround in the
issue (see Troubleshooting, fallback).

### 11. Smoke test

Dispatch **test** agent to verify the deployed version is functional.

---

## Hotfix Checklist

For urgent fixes that cannot wait for a normal release cycle.

### 1. Start the hotfix branch

```bash
git flow hotfix start <version>
```

Hotfix branches cut from `master`, not `develop`.

### 2. Implement the fix

Dispatch a **minion** with a focused, minimal fix. Then dispatch **reviewer** to read the diff.

### 3. Bump versions

Same as release checklist steps 2–4: bump root `Cargo.toml` (`[package] version`), any independently versioned
packages that changed, and the corresponding xbps templates.

### 4. Commit

The minion commits with a conventional commit message describing the fix:

```
fix(<scope>): <description of the fix>
```

Followed by a second commit for version bumps:

```
chore(release): bump to <version>
```

### 5. Finish the hotfix

Only after Joakim's OK on Ludwig's page.

```bash
git flow hotfix finish -m "<tag annotation>" <version>
```

Merges to `master` AND `develop`, creates the tag.

### 6. Push and deploy

Agents never push: Joakim runs this.

```bash
git push github master develop vX.Y.Z
```

Wait for CI to build and publish, then dispatch **devops** to deploy as per steps 10–11
of the release checklist: through the console Updates path (stage2 first, then prod), not
SSH `xbps-install`. A hotfix deploy is a rehearsal too.

---

## Agent Dispatch Summary

The coordinator follows this document and dispatches:

| Step | Agent | Tool |
|------|-------|------|
| Planning | **glenn-c** | Validate feature scope against roadmap |
| Implementation, docs, commit | **minion** | `just check`, `just test`, `just lint`, `git` |
| Review | **reviewer** | Read-only; repeat until it says merge |
| Deploy | **devops** | Console Updates page; read-only `ssh -4 admin@<host>` |
| Packaging (CI) | **ci** | Triggered automatically on `master` push |
| Push | Joakim | Agents never push |

---

## Branch Model Reference

| Branch | Purpose |
|--------|---------|
| `master` | Production — CI builds packages from here |
| `develop` | Integration branch — all features merge here |
| `feature/<name>` | Feature development, branches from `develop` |
| `release/<version>` | Release preparation, branches from `develop` |
| `hotfix/<version>` | Urgent fixes, branches from `master` |

Remote name is `github` (not `origin`).

---

## Commit Message Format

All commits follow [Conventional Commits](https://www.conventionalcommits.org/).
See `.claude/skills/conventional-commits/SKILL.md` for MDMA-specific scopes and examples.

```
<type>(<scope>): <description>

# Examples:
feat(playback): add crossfade between tracks
fix(library): handle empty inbox on first boot
chore(release): bump to 0.9.0
docs(beacon): update provisioning workflow
```

---

## Troubleshooting

### Services not responding after deploy

Check the console Updates page first: did every `mdma-*` package update, and did the toast
report an error? Verify read-only (`xbps-query -l | grep mdma`, `sv status`, logs). A
package that installed but whose service did not restart is a finding in the official path:
file an issue.

Fallback, only with Joakim's OK and recorded as a workaround: restart by hand via
`ssh -4 admin@mdma-johlyroger.local`, in order library → audio → playback → gateway →
bandcamp → acid → admin → console (console last).

### Package build fails in CI

Check the GitHub Actions run log. Common causes:
- xbps template `version=` does not match `Cargo.toml` version (`just pkg-verify-static`)
- `pkg-verify` reports a package that differs from its srcpkg (reproduce locally with
  `just pkg-build-all && just pkg-verify --require-all`)
- Working tree dirty after the build (the step prints `git status --porcelain` and `git diff --stat`)
- Cross-compilation target misconfigured

### Version mismatch between Pi and expected

Diagnosis (read-only, with Joakim's OK) via `ssh -4 admin@mdma-johlyroger.local`:

```
xbps-query -S mdma-playback   # show installed version and details
```

Then use the console's Check for updates and Update. The commands below are a **fallback**
(the official path is broken; Joakim's OK, record as a workaround):

```
xbps-install -S               # force re-sync repository index
xbps-install -Su              # update to latest
```

### Rollback a bad deploy

There is no official rollback yet, so this is a **fallback**: needs Joakim's OK, and the
missing rollback is itself worth an issue. Via `ssh -4 admin@mdma-johlyroger.local`:

```
sudo xbps-install -f mdma-playback-0.7.0_1
```
