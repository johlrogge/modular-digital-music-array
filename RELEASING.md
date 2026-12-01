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

Use `mcp__git-write__git_flow` with `action: "feature start"` / `"feature finish"`.

Dispatch agents in this order for each feature:

1. **glenn-c** — validate the feature aligns with the roadmap and product vision
2. **code-minion** — implement the feature (uses `mcp__rust-codebase__hygiene_report` before reporting)
3. **architect** — review all changed files for duplication, fragility, missed reuse
4. If architect finds issues → **code-minion** to fix, re-run architect until clean
5. **commit** — commit with conventional commit message

Push develop:
```bash
git push github develop
```

---

## Release Checklist

### 1. Start the release branch

Use `mcp__git-flow-release__gitflow_release_start` with the target version.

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
Run `just pkg-verify-static` to check all templates against `Cargo.toml`.

Packages to check:

```
void-packages/srcpkgs/beacon/template
void-packages/srcpkgs/mdma-library/template
void-packages/srcpkgs/mdma-audio/template
void-packages/srcpkgs/mdma-playback/template
void-packages/srcpkgs/mdma-gateway/template
void-packages/srcpkgs/mdma-bandcamp/template
void-packages/srcpkgs/mdma-console/template
void-packages/srcpkgs/mdma-acid/template
void-packages/srcpkgs/mdma-admin/template
```

### 5. Update documentation

Dispatch **documenter** to update all README.md files with the new version.

### 6. Commit the version bumps

Dispatch **commit** with message:

```
chore(release): bump to <version>
```

### 7. Finish the release

Use `mcp__git-flow-release__gitflow_release_finish` with the version and a tag annotation
message summarising what the release contains. This merges to `master` and `develop` and
creates the tag.

### 8. Push everything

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
fails, re-run it; assets are uploaded with `--clobber`. `scripts/install-mdma.sh`
installs from the latest release. A tag containing `-` (for example `v0.39.0-rc.1`)
is published as a prerelease. On a tag run CI also checks that `mdma --version`
equals `Version: <tag without v>`.

**Installer compatibility contract.** Users run `scripts/install-mdma.sh` from
`master`, so the master version must install every published tag. Keep the asset names
`mdma-<os>-<arch>.tar.gz` (`mdma-macos-arm64`, `mdma-linux-x86_64`) plus `SHA256SUMS`
(`<sha256>  <asset>` lines), and the binaries `mdma` and `mdma-tui` at the tarball root.
If any of that changes, update the installer to handle both the old and new layout in
the same commit. The matching header is in `scripts/install-mdma.sh`.

GitHub Actions triggers on the `master` push:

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
recipes, the dev loop; release packages never do.)

Deploy through the console, in this order:

1. Check for updates (`POST /check-updates`: `xbps-install -S`, then `-Sun`, filtered to
   `mdma-*` and `beacon`).
2. Update each `mdma-*` package (`POST /update/<package>`: `xbps-install -uy <package>`,
   then `sv restart` of the service with the same name). The console does not restart
   anything else, and a failed restart is only logged, so the response is still 200.
3. Update `mdma-console` last. It restarts itself, so the request never answers; the page
   expects the dropped connection, waits for `/health` and reloads.

Joakim can click it. Otherwise **devops** triggers the same routes on the Pi against
`localhost` (console listens on port 80, no base path; python3 `urllib`, there is no curl on
the Pi):

```
python3 -c "import urllib.request as u; print(u.urlopen(u.Request('http://localhost/check-updates', method='POST')).status)"
python3 -c "import urllib.request as u; print(u.urlopen(u.Request('http://localhost/update/mdma-library', method='POST')).status)"
```

`GET /api/packages` lists installed versions and pending updates. The page reports results
as a toast per action ("Updated <pkg>" or the failure) and a summary line ("N updates
available").

Services that restart: the console restarts the service named like the package, so
`mdma-library`, `mdma-audio`, `mdma-playback`, `mdma-gateway`, `mdma-bandcamp`,
`mdma-console`, `mdma-acid`, `mdma-admin` (and `beacon`) are all covered; there is no
dependency ordering, so update them one after another. `mdma-klog` ships inside
`mdma-admin` and is never restarted on upgrade, by design.

Breaking-protocol releases (major bump, or an upgrade note in the changelog) need all
`mdma-*` packages updated together before judging health; mixed versions fail until the
last package is in.

**Verify over SSH, read-only** (`mcp__ssh__ssh_run`, host `pi` for prod, stage2 host for
stage2):

```
xbps-query -l | grep mdma
sudo sv status /var/service/mdma-*
```

Then read the service logs (read-only) for errors after the restart.

**Known open questions to check on the first rehearsal** (watch for these; Joakim files issues):

- (a) The console runs as the unprivileged `mdma` user (`chpst -u mdma`) and calls
  `xbps-install` and `sv` without sudo. Updates may fail with permission errors.
- (b) Each package's INSTALL script restarts its own service. For `mdma-console` that kills
  the console in the middle of `xbps-install`.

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

Use `mcp__git-flow-release__gitflow_hotfix_start` with the patch version.
Hotfix branches cut from `master`, not `develop`.

### 2. Implement the fix

Dispatch **code-minion** with a focused, minimal fix. Then dispatch **architect** to review.

### 3. Bump versions

Same as release checklist steps 2–4: bump root `Cargo.toml` (`[package] version`), any independently versioned
packages that changed, and the corresponding xbps templates.

### 4. Commit

Dispatch **commit** with a conventional commit message describing the fix:

```
fix(<scope>): <description of the fix>
```

Followed by a second commit for version bumps:

```
chore(release): bump to <version>
```

### 5. Finish the hotfix

Use `mcp__git-flow-release__gitflow_hotfix_finish` with the version and a tag annotation
message. Merges to `master` AND `develop`, creates the tag.

### 6. Push and deploy

```bash
git push github master develop vX.Y.Z
```

Wait for CI to build and publish, then dispatch **devops** to deploy as per steps 10–11
of the release checklist: through the console Updates path (stage2 first, then prod), not
SSH `xbps-install`. A hotfix deploy is a rehearsal too.

---

## Agent Dispatch Summary

| Step | Agent | MCP / Tool |
|------|-------|------------|
| Planning | **glenn-c** | Validate feature scope against roadmap |
| Implementation | **code-minion** | `mcp__rust-codebase__hygiene_report` |
| Review | **architect** | Read-only; repeat until clean |
| Documentation | **documenter** | Update READMEs with new version |
| Commit | **commit** | `mcp__git-write__git_commit` |
| Deploy | **devops** | `mcp__just-deploy__just_run`, `mcp__ssh__ssh_run` |
| Packaging (CI) | **ci** | Triggered automatically on `master` push |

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
`mcp__ssh__ssh_run` with host `pi`, in order library → audio → playback → gateway →
bandcamp → acid → admin → console (console last).

### Package build fails in CI

Check the GitHub Actions run log. Common causes:
- xbps template `version=` does not match `Cargo.toml` version (`just pkg-verify-static`)
- `pkg-verify` reports a package that differs from its srcpkg (reproduce locally with
  `just pkg-build-all && just pkg-verify --require-all`)
- Working tree dirty after the build (the step prints `git status --porcelain` and `git diff --stat`)
- Cross-compilation target misconfigured

### Version mismatch between Pi and expected

Diagnosis (read-only) via `mcp__ssh__ssh_run` with host `pi`:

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
missing rollback is itself worth an issue. Via `mcp__ssh__ssh_run` with host `pi`:

```
sudo xbps-install -f mdma-playback-0.7.0_1
```
