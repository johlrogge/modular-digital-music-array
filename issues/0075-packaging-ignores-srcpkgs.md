---
status: done
---

# Packaging: create-service-package.sh ignores most of void-packages/srcpkgs

Moved from GitHub #75.
Labels: bug

`just pkg-build-all` builds all 9 packages with `scripts/package/create-service-package.sh`; xbps-src never runs. The script reads only `srcpkgs/<pkg>/files/<pkg>/run` and drops the rest: other service directories (`files/beacon-wifi/`), `log/run`, `INSTALL` (replaced by boilerplate plus `scripts/package/install/<pkg>.sh`), `REMOVE`, and the template's `depends`, `short_desc` and `conf_files`. So the 0.29.0 beacon had no `beacon-wifi`, and #73's gateway `REMOVE` and `depends="avahi"` wouldn't ship. The real setup logic lives only in `scripts/package/install/*.sh`, while the srcpkgs' INSTALLs and `do_build`/`do_install` are dead code. The 0.29.0 beacon also reported its build as `7893d05-dirty`.

Decided (option A): `void-packages/srcpkgs/<pkg>` is the single source of truth. The script takes `--srcpkg`, reads the template fields, copies INSTALL and REMOVE verbatim (the install scripts and `--extra-dirs` move into INSTALL), copies every `files/<d>/` with a `run` to `etc/sv/<d>/` (generating `log/run` only if absent), uses a `files/rootfs/**` overlay instead of `--extra-files`, and takes the version from Cargo.toml (drop `version=` from templates or have CI compare). Dead template code is removed or marked. xbps-src was rejected: it can't use polylith profiles or zigbuild and builds only from tag tarballs.

Done when, as well, `scripts/ci/verify-packages.sh` (`just pkg-verify`) runs after `pkg-build-all` and before signing and fails on a missing service dir or file, INSTALL/REMOVE differing from the srcpkg, mismatched depends, conf_files or version, or a dirty `git status --porcelain`; a static variant runs in the `test` job, and `ci-simulate` runs it too.

Note: #72's comment says beacon-wifi shipped in 0.30.0, so part of this may be done; check what remains.

Done: 99367f0e (--srcpkg, verify-packages.sh).
