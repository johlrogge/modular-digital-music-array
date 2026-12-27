---
status: open
roadmap: development-workflow
---

# No recipe installs a local package build on a provisioned node

To check #276 S1 on stage2 (Ludwig question 1054), devops had no documented way to install a package built by `just pkg-build-all` on a node that is already provisioned: `just pkg-test-install` assumes root ssh and installs the beacon. It copied the `.xbps` files and `aarch64-repodata` to `/tmp/lrepo` on the Pi, ran `sudo xbps-install -y -R /tmp/lrepo -u mdma-audio mdma-library`, and removed the directory. `just pkg-build-all` also modified `Cargo.lock`, which had to be undone by hand.

Done when a recipe (`just pkg-install-local <node> <pkg>…`, refusing production like the deploy recipes) does this and the runbook names it. That `pkg-build-all` leaves `Cargo.lock` as it found it is #117 (a build in any profile leaves Cargo.lock unchanged).
