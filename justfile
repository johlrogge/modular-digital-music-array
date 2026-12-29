# cargo-zigbuild uses this zig wrapper, which strips the unsupported
# -Wl,--fix-cortex-a53-843419 flag passed by newer rustc (see script header).
export CARGO_ZIGBUILD_ZIG_PATH := `realpath scripts/ci/zig-filter.sh`

# Shared ssh/scp options for deploy recipes: never prompt, fail fast.
# Plain ssh: ~/.ssh/config, known_hosts and the ssh agent.
deploy_ssh_opts := "-4 -o BatchMode=yes -o ConnectTimeout=10"

default:
    just --list

# Check prerequisites for package building
[group('setup')]
check-prereqs:
    ./scripts/utils/check-prerequisites.sh

# Compile-check the workspace (dev profile) and type-check the console JS
[group('build')]
check: console-js-check
    cargo polylith cargo --profile dev check

# Run the workspace tests (dev profile), the console's JS unit tests and the newtype ratchet's tests
[group('test')]
test: console-js-test test-newtypes
    cargo polylith cargo --profile dev test

# Lint the workspace and its tests with clippy (dev profile), then the newtype ratchet; any warning fails
[group('build')]
lint: && newtypes-check
    cargo polylith cargo --profile dev clippy --all-targets -- -D warnings

# Hold each file's primitives-where-a-newtype-belongs to its count in lints/newtypes.baseline
[group('build')]
newtypes-check:
    lints/newtypes.sh check

# Lower lints/newtypes.baseline to today's counts (never raises one); --moved takes moves between files
[group('build')]
newtypes-baseline *args:
    lints/newtypes.sh baseline {{args}}

# Run the newtype ratchet's tests (lints/newtypes_test.sh) on a fixture crate
[group('test')]
test-newtypes:
    lints/newtypes_test.sh

# List the local issues in issues/
issues:
    ludwig issues

# watch and run check, test, build and clippy when files change
[group('build')]
watch:
    cargo polylith cargo --profile dev watch -x check -x test -x build -x clippy

# just build
[group('build')]
build:
    cargo polylith cargo --profile dev build

# Run the cucumber (acceptance) tests; CI runs them instrumented in test-baseline-check
[group('test')]
bdd:
    cargo polylith cargo --profile dev build -q --bin mdma
    cargo polylith cargo --profile dev test -p mdma-bdd --test cucumber -- -vv

# Run the tests of the crates that sit on the file-backed fact store (production profile).
# The dev profile swaps in the in-memory store, which keeps no log files, so tests of
# what lands in which file (acid-service) are only complete here.
# Also covers production-only crates that the dev profile never builds, such as
# capture-input-pipewire.
[group('test')]
test-file-store:
    cargo polylith cargo --profile production test -p acid-service -p acid-client -p fact-store-file -p library-service -p capture-input-pipewire

# Run the workspace tests with a private TMPDIR; fail if tests leave files or sockets there (#209)
[group('test')]
test-tmp-leaks:
    deno run --allow-run --allow-read --allow-write --allow-env scripts/ci/test-baseline.ts tmp-leaks

# Remove test socket dirs of dead runs from $TMPDIR/mdma-ts-<uid> (ADR-056); live runs are left alone
[group('test')]
test-sockets-sweep:
    deno run --allow-run --allow-read --allow-write --allow-env scripts/ci/socket-sweep.ts

# Prune stale cargo artifacts in a target dir (default target): drop incremental, keep newest 2 hash variants per crate; --dry-run, --coverage
[group('test')]
[positional-arguments]
target-prune *args:
    deno run --allow-read --allow-write scripts/ci/target-prune.ts "$@"

# Run the console's JS unit tests (deno)
[group('test')]
console-js-test:
    #!/usr/bin/env bash
    set -euo pipefail
    shopt -s nullglob
    # Plugin tests live in projects/<pkg>/console/tests/ (ADR-049 section 9); there may be none yet.
    # The console's deno.json turns on sloppy imports, so `./x.js` finds `x.ts` (ADR-068 D3). tests-js/ is
    # scanned for .js and .ts tests alike. templates/ is read for app.html's markup; check-host.sh is read for the library measurement's production names.
    deno test --config projects/mdma-console/deno.json --no-check --allow-read=projects/mdma-console/static,projects/mdma-console/templates,scripts/deploy/check-host.sh projects/mdma-console/tests-js/ projects/*/console/tests/*.test.js

# Type-check the console JS and TS (JSDoc types in `// @ts-check` files, real types in .ts; via deno check)
[group('test')]
console-js-check:
    #!/usr/bin/env bash
    set -euo pipefail
    shopt -s nullglob
    deno check --config projects/mdma-console/deno.json projects/mdma-console/static/js/*.js projects/mdma-console/static/js/*.ts projects/mdma-console/static/js/ui/*.ts projects/mdma-console/tests-js/*.ts projects/mdma-console/tests-js/ui/*.ts projects/mdma-console/measure/*.ts projects/*/console/*.js

# Measure the console's Up next redraw cost on <host> in headless Chromium (#274); `label` names the rows deployed there.
# Fills Up next through /api/queue/edit (60, the library's count, 1,000, 10,000) and puts it back; refuses a playing node.
# Three targets, each sampled on its own: the full player's Up next panel open and closed (on #/settings), and #/queue.
# How the node is reached and what Deno may do: _console-measure.
# `cpu` slows the browser's CPU that many times (DevTools throttling). Samples and the saved queue go to target/measure/.
[group('test')]
console-measure-upnext host label cpu="1" *flags: (_check-deploy-host "console-measure-upnext" host flags) (_console-measure "upnext" host label cpu)

# Compare two Up next measurements (console-measure-upnext's JSON files): per target, median and p95 of each, b's p95 over a's
[group('test')]
console-measure-upnext-compare a b:
    deno run --config projects/mdma-console/deno.json --allow-read projects/mdma-console/measure/upnext.ts compare {{quote(a)}} {{quote(b)}}

# The library's own catalogue, then 1,000 and 10,000 made-up rows that the harness serves to this browser only (labelled
# synthetic in the JSON). Scenarios: first draw, a player event, one row, a sort click, a viewport scroll, End; scroll and
# End are judged against the frame budget alone. The one-row change marks one drawn track liked and unmarks it through the
# console's API: real mark facts on <host> for good, counted in the output; every mark it set is taken off again on every
# way out. Production is refused, with no override (here and in the harness). `cpu`, samples: as console-measure-upnext.
# Measure the console's library Tracks tab (#274 S3) on <host> in headless Chromium; `label` names the build deployed there.
[group('test')]
console-measure-library host label cpu="1": (_check-deploy-host "console-measure-library" host) (_console-measure "library" host label cpu)

# Compare two library measurements (console-measure-library's JSON files): per length and scenario, b's p95 over a's
[group('test')]
console-measure-library-compare a b:
    deno run --config projects/mdma-console/deno.json --allow-read projects/mdma-console/measure/library.ts compare {{quote(a)}} {{quote(b)}}

# Measure the console's playlist workbench (#274 S4) on <host> in headless Chromium; `label` names the build deployed there.
# Read-only: the playlist (60 and 1,000 lines over the node's tracks) is made up and served to this browser only, and
# the catalogue is the node's own, then 1,000 and 10,000 made-up rows, as console-measure-library's (all labelled
# synthetic in the JSON). Scenarios: first draw, a player event, a library scroll, library End, a cursor step (Down in
# the playlist pane); no edit and no mark, so nothing is written on the node. Production is refused all the same, with
# no override. `cpu`, samples: as console-measure-upnext.
[group('test')]
console-measure-workbench host label cpu="1": (_check-deploy-host "console-measure-workbench" host) (_console-measure "workbench" host label cpu)

# Compare two workbench measurements (console-measure-workbench's JSON files): per catalogue, playlist and scenario, b's p95 over a's
[group('test')]
console-measure-workbench-compare a b:
    deno run --config projects/mdma-console/deno.json --allow-read projects/mdma-console/measure/workbench.ts compare {{quote(a)}} {{quote(b)}}

# Read-only: the catalogue is the node's own, then 1,000 and 10,000 made-up rows, as console-measure-library's (labelled
# synthetic in the JSON), served to this browser only. Scenarios: first draw (the switch from Tracks), a catalogue event
# (one album's artist changed in the served catalogue, then back), a narrowing answer (a word typed in the bar), a player
# event (which may draw nothing; the table says how often it changed the DOM). Nothing is written on the node. Production
# is refused all the same, with no override. `cpu`, samples: as console-measure-upnext.
# Measure the console's library Albums grid (#262 S5.2) on <host> in headless Chromium; `label` names the build deployed there.
[group('test')]
console-measure-grids host label cpu="1": (_check-deploy-host "console-measure-grids" host) (_console-measure "grids" host label cpu)

# Compare two grids measurements (console-measure-grids's JSON files): per catalogue and scenario, b's p95 over a's
[group('test')]
console-measure-grids-compare a b:
    deno run --config projects/mdma-console/deno.json --allow-read projects/mdma-console/measure/grids.ts compare {{quote(a)}} {{quote(b)}}

# Internal: run the console measurement `harness` (projects/mdma-console/measure/<harness>.ts) on <host>, after its guard.
# The node is reached over plain HTTP at the address its ssh config gives (scripts/deploy/node-address.sh, resolved once,
# here, and handed to the harness); Deno may speak only to that address and to Chromium's DevTools on 127.0.0.1, and read
# only its output, the temporary directory and scripts/deploy/check-host.sh (production's names, for the library's refusal).
_console-measure harness host label cpu:
    #!/usr/bin/env bash
    set -euo pipefail
    # devenv.nix's chromium, not whatever the host has installed.
    chromium="${DEVENV_PROFILE:-}/bin/chromium"
    if [ -z "${DEVENV_PROFILE:-}" ] || [ ! -x "$chromium" ]; then echo "error: no chromium from devenv.nix: run this in the devenv shell (devenv shell -- just console-measure-{{harness}} …)" >&2; exit 1; fi
    out="$PWD/target/measure"
    tmp="${TMPDIR:-/tmp}"
    mkdir -p "$out"
    address="$(bash scripts/deploy/node-address.sh {{quote(host)}})"
    net="$address"
    case "$address" in *:*) net="[$address]" ;; esac
    MDMA_CHROMIUM="$chromium" deno run --config projects/mdma-console/deno.json \
        --allow-net=127.0.0.1,"$net" --allow-run="$chromium" --allow-env=MDMA_CHROMIUM,PATH,TMPDIR \
        --allow-read="$out","$tmp","$PWD/scripts/deploy/check-host.sh" --allow-write="$out","$tmp" \
        projects/mdma-console/measure/{{harness}}.ts measure {{quote(host)}} "$address" {{quote(label)}} "$out" --cpu-throttle {{quote(cpu)}}

# Test the console extension packaging helpers (scripts/package/lib-srcpkg.sh) on a fixture
[group('test')]
console-ext-package-test:
    bash scripts/package/test-console-extension.sh

# Test scripts/install-mdma.sh: argument parsing, the ~/.zprofile line, a whole install from stub binaries (no network)
[group('test')]
installer-test:
    bash -n scripts/install-mdma.sh
    deno test --no-check --allow-run --allow-read --allow-write --allow-env scripts/install-mdma.test.ts

# Test scripts/deploy/node-address.sh (a node's address from `ssh -G`) against a stub ssh
[group('test')]
node-address-test:
    deno test --no-check --allow-run --allow-read --allow-write --allow-env scripts/deploy/node-address.test.ts

# Fail if a crate's coverage is >0.3 below its best in quality/test-baseline.json, warn within 0.3 (test counts are info only)
[group('test')]
test-baseline-check:
    deno run --allow-run --allow-read --allow-write --allow-env scripts/ci/test-baseline.ts check

# Run the Deno tests for the baseline script's merge logic
[group('test')]
test-baseline-script-test:
    deno test --allow-read --allow-write --allow-run scripts/ci/

# Update quality/test-baseline.json: test counts as measured; --coverage-from <CI file> raises coverage marks
# it beats (never lowers them); a removed crate needs --allow-decrease "<reason>"
[group('test')]
[positional-arguments]
test-baseline-update *args:
    deno run --allow-run --allow-read --allow-write --allow-env scripts/ci/test-baseline.ts update "$@"

# Cross-compile a standard MDMA binary for aarch64
[group('build')]
cross bin label=bin:
    #!/usr/bin/env bash
    set -euo pipefail
    export ZIG_GLOBAL_CACHE_DIR="${XDG_CACHE_HOME:-$HOME/.cache}/zig"
    mkdir -p "$ZIG_GLOBAL_CACHE_DIR"
    echo "Building {{label}} for aarch64..."
    cargo polylith cargo --profile dev zigbuild --release --target aarch64-unknown-linux-gnu.2.38 --bin {{bin}}
    echo ""
    echo "{{label}} built!"
    file target/aarch64-unknown-linux-gnu/release/{{bin}}
    ls -lh target/aarch64-unknown-linux-gnu/release/{{bin}}

# Quick cross-compile beacon using cargo-zigbuild (dev profile workspace)
[group('build')]
beacon-cross:
    #!/usr/bin/env bash
    set -euo pipefail
    export ZIG_GLOBAL_CACHE_DIR="${XDG_CACHE_HOME:-$HOME/.cache}/zig"
    mkdir -p "$ZIG_GLOBAL_CACHE_DIR"
    echo "Building Beacon for aarch64..."
    cargo polylith cargo --profile dev zigbuild --release --target aarch64-unknown-linux-gnu.2.38 \
        --bin beacon
    echo ""
    echo "Beacon built!"
    file target/aarch64-unknown-linux-gnu/release/beacon
    ls -lh target/aarch64-unknown-linux-gnu/release/beacon

# Build beacon with native cargo (requires system cross-compiler)
[group('build')]
beacon-native:
    cargo polylith cargo --profile dev build --release --target aarch64-unknown-linux-gnu \
        --bin beacon
    @echo ""
    @file target/aarch64-unknown-linux-gnu/release/beacon
    @ls -lh target/aarch64-unknown-linux-gnu/release/beacon

# Check beacon dependencies for cross-compilation compatibility
[group('build')]
beacon-deps:
    cargo polylith cargo --profile dev tree --target aarch64-unknown-linux-gnu

# Set up Cargo config for cross-compilation (native gcc method)
[group('build')]
setup-cross:
    #!/usr/bin/env bash
    set -euo pipefail
    echo "Setting up Cargo cross-compilation config..."
    mkdir -p .cargo
    if [ ! -f .cargo/config.toml ]; then
        echo '[target.aarch64-unknown-linux-gnu]' > .cargo/config.toml
        echo 'linker = "aarch64-linux-gnu-gcc"' >> .cargo/config.toml
        echo '' >> .cargo/config.toml
        echo '[build]' >> .cargo/config.toml
        echo '# Uncomment to make aarch64 the default target' >> .cargo/config.toml
        echo '# target = "aarch64-unknown-linux-gnu"' >> .cargo/config.toml
        echo "✅ Created .cargo/config.toml"
    else
        echo "⚠️  .cargo/config.toml already exists"
        cat .cargo/config.toml
    fi

# Check if cross-compilation toolchain is available
[group('build')]
check-toolchain:
    #!/usr/bin/env bash
    echo "Checking cross-compilation options..."
    echo ""
    if command -v cargo-zigbuild &> /dev/null; then
        echo "cargo-zigbuild available (recommended)"
        echo "   Use: just beacon-cross"
    else
        echo "cargo-zigbuild not found"
        echo "   Restart devenv shell or add cargo-zigbuild to devenv.nix"
    fi
    echo ""
    if command -v zig &> /dev/null; then
        echo "zig available: $(zig version)"
    else
        echo "zig not found"
        echo "   Restart devenv shell or add zig to devenv.nix"
    fi
    echo ""
    if command -v aarch64-linux-gnu-gcc &> /dev/null; then
        echo "aarch64-linux-gnu-gcc available (alternative)"
        echo "   Use: just beacon-native"
    else
        echo "aarch64-linux-gnu-gcc not found (optional)"
    fi
    echo ""
    echo "Rust target:"
    if rustup target list 2>/dev/null | grep -q "aarch64-unknown-linux-gnu"; then
        echo "aarch64-unknown-linux-gnu target installed"
    elif rustc --print target-list | grep -q "aarch64-unknown-linux-gnu"; then
        echo "aarch64-unknown-linux-gnu target available"
    else
        echo "aarch64-unknown-linux-gnu target not available"
    fi

# Watch beacon and rebuild on changes (for development)
[group('dev')]
beacon-watch:
    cargo polylith cargo --profile dev watch -x 'build --bin beacon'

# Run beacon locally (x86_64 - for development/testing)
[group('dev')]
beacon-run:
    cargo polylith cargo --profile dev run --bin beacon

# Build beacon for current platform (development)
[group('dev')]
beacon-dev:
    cargo polylith cargo --profile dev build --bin beacon
    @ls -lh target/debug/beacon

# Rapid deploy beacon to Pi for development iteration
# Set PI_PASSWORD env var or it defaults to 'voidlinux'
[group('dev')]
deploy-dev: beacon-cross
    #!/usr/bin/env bash
    set -euo pipefail

    HOST="welcome-to-mdma.local"
    BEACON="target/aarch64-unknown-linux-gnu/release/beacon"
    PASS="${PI_PASSWORD:-voidlinux}"

    # Helper function for SSH commands
    run_ssh() {
        if ssh -4 -o BatchMode=yes -o ConnectTimeout=5 "root@${HOST}" true 2>/dev/null; then
            ssh -4 "root@${HOST}" "$@"
        else
            sshpass -p "$PASS" ssh -4 -o StrictHostKeyChecking=no "root@${HOST}" "$@"
        fi
    }

    # Helper function for SCP
    run_scp() {
        if ssh -4 -o BatchMode=yes -o ConnectTimeout=5 "root@${HOST}" true 2>/dev/null; then
            scp -4 "$@"
        else
            sshpass -p "$PASS" scp -4 -o StrictHostKeyChecking=no "$@"
        fi
    }

    echo "Deploying beacon to $HOST..."

    # Copy binary to Pi
    run_scp "$BEACON" "root@${HOST}:/tmp/"

    # Stop service, move binary, ensure logging is set up, restart
    run_ssh 'sv stop beacon 2>/dev/null || true; mv /tmp/beacon /usr/bin/; mkdir -p /var/log/beacon /etc/sv/beacon/log; if [ ! -f /etc/sv/beacon/log/run ]; then echo "#!/bin/sh" > /etc/sv/beacon/log/run; echo "exec svlogd -tt /var/log/beacon" >> /etc/sv/beacon/log/run; chmod +x /etc/sv/beacon/log/run; rm -f /var/service/beacon; sleep 1; ln -sf /etc/sv/beacon /var/service/beacon; sleep 2; else sv start beacon 2>/dev/null || true; fi'

    echo "Beacon deployed and restarted!"
    echo ""
    echo "Tailing logs (Ctrl+C to stop)..."
    run_ssh 'tail -n 30 -f /var/log/beacon/current'

# ============================================================================
# CI/CD Build Recipes (Work Locally and in GitHub Actions)
# ============================================================================

# Build a single MDMA binary for CI
[group('ci')]
ci-build bin:
    ./scripts/ci/build-binary.sh {{bin}}

# Build beacon for CI/CD (local or GitHub Actions)
[group('ci')]
ci-build-beacon: (ci-build "beacon")

# Package beacon into deployable archive (legacy tar.gz format)
[group('ci')]
ci-package-beacon:
    #!/usr/bin/env bash
    set -euo pipefail
    echo "📦 Packaging beacon..."
    TIMESTAMP=$(date +%Y%m%d-%H%M%S)
    PACKAGE_NAME="mdma-beacon-${TIMESTAMP}.tar.gz"

    mkdir -p dist
    tar -czf "dist/${PACKAGE_NAME}" \
        -C target/aarch64-unknown-linux-gnu/release \
        beacon

    echo "✅ Packaged: dist/${PACKAGE_NAME}"
    ls -lh "dist/${PACKAGE_NAME}"

# Full CI pipeline (build + strip + package) - legacy tar.gz
[group('ci')]
ci-pipeline: ci-build-beacon ci-package-beacon
    @echo ""
    @echo "✅ CI Pipeline Complete!"
    @echo "   Beacon is ready for deployment"

# Test that beacon runs (sanity check)
[group('ci')]
ci-test-beacon:
    #!/usr/bin/env bash
    set -euo pipefail
    echo "🧪 Testing beacon binary..."
    BEACON="target/aarch64-unknown-linux-gnu/release/beacon"
    if [ ! -f "$BEACON" ]; then
        echo "❌ Beacon not built. Run 'just ci-build-beacon' first"
        exit 1
    fi

    # Can't actually run ARM binary on x86, but we can check it's valid
    echo "Checking binary format..."
    file "$BEACON" | grep -q "ARM aarch64" || {
        echo "❌ Not an ARM64 binary!"
        exit 1
    }

    echo "Checking binary is executable..."
    test -x "$BEACON" || {
        echo "❌ Not executable!"
        exit 1
    }

    echo "✅ Beacon binary looks good (ARM64, executable)"

# Clean CI artifacts
[group('ci')]
ci-clean:
    rm -rf dist/
    rm -rf target/aarch64-unknown-linux-gnu/release/beacon
    @echo "✅ CI artifacts cleaned"

# Simulate full CI pipeline locally
[group('ci')]
ci-simulate:
    #!/usr/bin/env bash
    set -euo pipefail
    echo "🎭 Simulating CI Pipeline Locally"
    echo "=================================="
    echo ""
    just ci-pipeline
    just ci-test-beacon
    just console-js-test
    just console-js-check
    just test-baseline-script-test
    just installer-test
    just node-address-test
    just console-ext-package-test
    just pkg-verify-static
    just pkg-build-all
    just pkg-verify --require-all
    echo ""
    echo "✅ Local CI simulation complete!"
    echo "   This is exactly what GitHub Actions will run"

# Check for local path dependencies (fails CI)
[group('ci')]
ci-check-deps:
    #!/usr/bin/env bash
    set -euo pipefail
    echo "🔍 Checking for local path dependencies..."

    FOUND_PATHS=0
    for file in $(find . -name "Cargo.toml" -not -path "./target/*"); do
        if grep -E '^\s*path\s*=\s*"' "$file" | grep -v "workspace = true" > /dev/null 2>&1; then
            echo "❌ Found local path dependency in: $file"
            grep -n -E '^\s*path\s*=\s*"' "$file" | grep -v "workspace = true"
            FOUND_PATHS=1
        fi
    done
    if [ $FOUND_PATHS -eq 1 ]; then
        echo ""
        echo "❌ ERROR: Local path dependencies found!"
        echo "These will fail in CI. Use git dependencies instead:"
        echo '  stainless-facts = { git = "https://github.com/johlrogge/stainless_facts" }'
        exit 1
    fi

    echo "✅ No local path dependencies found"

# ============================================================================
# Void Package Building (Scripts-Based - No Auto-Install!)
# ============================================================================

# Build all binaries for CI in minimal cargo zigbuild invocations (Phase 1: 5 simple, Phase 2: playback)
[group('ci')]
ci-build-all: setup-playback-sysroot
    ./scripts/ci/build-all.sh

# Build beacon Void package
[group('package')]
pkg-beacon:
    ./scripts/package/create-package.sh

# Build mdma-library for CI (dev profile workspace)
[group('ci')]
ci-build-library:
    #!/usr/bin/env bash
    set -euo pipefail
    export ZIG_GLOBAL_CACHE_DIR="${XDG_CACHE_HOME:-$HOME/.cache}/zig"
    mkdir -p "$ZIG_GLOBAL_CACHE_DIR"
    echo "Building mdma-library for aarch64..."
    cargo polylith cargo --profile dev zigbuild --release --target aarch64-unknown-linux-gnu.2.38 \
        --bin mdma-library

# Build mdma-console for CI
[group('ci')]
ci-build-console: (ci-build "mdma-console")

# Build mdma-playback for CI
[group('ci')]
ci-build-playback:
    ./scripts/ci/build-playback.sh

# Build mdma-gateway for CI
[group('ci')]
ci-build-gateway:
    #!/usr/bin/env bash
    set -euo pipefail
    export ZIG_GLOBAL_CACHE_DIR="${XDG_CACHE_HOME:-$HOME/.cache}/zig"
    mkdir -p "$ZIG_GLOBAL_CACHE_DIR"
    echo "Building mdma-gateway for aarch64..."
    cargo polylith cargo --profile dev zigbuild --release --target aarch64-unknown-linux-gnu.2.38 \
        --bin mdma-gateway

# Build mdma-bandcamp for CI
[group('ci')]
ci-build-bandcamp:
    #!/usr/bin/env bash
    set -euo pipefail
    export ZIG_GLOBAL_CACHE_DIR="${XDG_CACHE_HOME:-$HOME/.cache}/zig"
    mkdir -p "$ZIG_GLOBAL_CACHE_DIR"
    echo "Building mdma-bandcamp for aarch64..."
    cargo polylith cargo --profile dev zigbuild --release --target aarch64-unknown-linux-gnu.2.38 \
        --bin mdma-bandcamp

# Build mdma-library Void package
[group('package')]
pkg-library:
    ./scripts/package/create-library-package.sh

# Build mdma-console Void package
[group('package')]
pkg-console:
    ./scripts/package/create-console-package.sh

# Build mdma-playback Void package
[group('package')]
pkg-playback:
    ./scripts/package/create-playback-package.sh

# Build mdma-gateway Void package
[group('package')]
pkg-gateway:
    ./scripts/package/create-gateway-package.sh

# Build mdma-bandcamp Void package
[group('package')]
pkg-bandcamp:
    ./scripts/package/create-bandcamp-package.sh

# Build mdma-usb Void package (an optional plugin, tagged mdma-plugin)
[group('package')]
pkg-usb:
    bash ./scripts/package/create-usb-package.sh

# Build mdma-share Void package (an optional plugin, config only: no binary)
[group('package')]
pkg-share:
    bash ./scripts/package/create-share-package.sh

# Build mdma-node-profile Void package (data only: the beacon's MDMA node profile, ADR-071)
[group('package')]
pkg-node-profile:
    bash ./scripts/package/create-node-profile-package.sh

# Build mdma-audio Void package
[group('package')]
pkg-audio:
    ./scripts/package/create-audio-package.sh

# Build mdma-capture Void package
[group('package')]
pkg-capture:
    bash ./scripts/package/create-capture-package.sh

# Build mdma-acid Void package (uses production profile for file-backed fact-store)
[group('package')]
pkg-acid:
    bash ./scripts/package/create-acid-package.sh

# Build mdma-admin Void package
[group('package')]
pkg-admin:
    ./scripts/package/create-admin-package.sh

# Create repository structure and index (all packages)
[group('package')]
pkg-repository: ci-build-all pkg-beacon pkg-node-profile pkg-library pkg-console pkg-playback pkg-audio pkg-capture pkg-acid pkg-admin pkg-gateway pkg-bandcamp pkg-usb pkg-share
    ./scripts/package/create-repository.sh

# Full package build pipeline (what CI runs!)
[group('package')]
pkg-build-all: check-prereqs pkg-repository
    @echo ""
    @echo "🎉 Package build complete!"
    @echo ""
    @echo "Repository ready at: build/repository/"
    @echo "Packages: beacon, mdma-node-profile, mdma-library, mdma-console, mdma-playback, mdma-audio, mdma-capture, mdma-acid, mdma-admin, mdma-gateway, mdma-bandcamp, mdma-usb (optional plugin), mdma-share (optional plugin)"
    @echo ""
    @echo "To test locally:"
    @echo "  1. Serve repository: just pkg-serve"
    @echo "  2. On Pi: configure and install"

# Verify built packages in build/packages/ against void-packages/srcpkgs/ (pass --require-all in CI)
[group('package')]
pkg-verify *args:
    bash ./scripts/ci/verify-packages.sh {{args}}

# Fast check of the srcpkg declarations only (no build needed)
[group('package')]
pkg-verify-static:
    bash ./scripts/ci/verify-packages.sh --static

# Serve repository locally for testing
[group('package')]
pkg-serve:
    ./scripts/package/serve-repository.sh

# Test package installation on local Pi
[group('package')]
pkg-test-install PI_HOST:
    ./scripts/package/test-install.sh {{PI_HOST}}

# Show package version
[group('package')]
pkg-version:
    ./scripts/utils/get-version.sh

# Bump package revision (for same version)
[group('package')]
pkg-bump-revision:
    ./scripts/utils/bump-revision.sh

# Clean package build artifacts
[group('package')]
pkg-clean:
    rm -rf build/
    @echo "🧹 Package build directory cleaned"

# ============================================================================
# Maintenance
# ============================================================================

# Create archive
[group('maintenance')]
archive:
    #!/usr/bin/env bash
    set -euo pipefail
    TIMESTAMP=$(date +%Y%m%d_%H%M%S)
    ARCHIVE_NAME="mdma-workspace-${TIMESTAMP}.tar.gz"
    echo "Creating archive: ${ARCHIVE_NAME}"
    tar \
      --exclude='target' \
      --exclude='node_modules' \
      --exclude='.git' \
      --exclude='*.iso' \
      --exclude='*.img' \
      --exclude='*.qcow2' \
      --exclude='.cargo/registry' \
      --exclude='.cargo/git' \
      --exclude='*.tar.gz' \
      --exclude='*.tar' \
      --exclude='*.tar.bz2' \
      --exclude='*/benches/test_data/*' \
      --exclude='*/tests/test_data/*' \
      --exclude='*.flac' \
      --exclude='*.wav' \
      --exclude='*.mp3' \
      --exclude='*.jsonl' \
      --exclude='build' \
      --exclude='phantomjs' \
      --exclude='node-compile-cache' \
      --exclude='hsperfdata_*' \
      --exclude='dist' \
      --exclude='*.xbps' \
      --exclude='uv-*.lock' \
      -czf "/tmp/${ARCHIVE_NAME}" .
    mv "/tmp/${ARCHIVE_NAME}" .
    echo "✅ Created: ${ARCHIVE_NAME}"
    ls -lh "${ARCHIVE_NAME}"

# ============================================================================
# Image Creation
# ============================================================================

# Validate sudo credentials early (before long builds)
[group('image')]
confirm-sudo:
    @echo "Image creation requires root. Requesting sudo now..."
    @sudo -v
    @sudo chown -R "$USER":"$USER" ~/mdma-images 2>/dev/null || true

# Create SD card image with beacon installed via xbps
[group('image')]
create-image: confirm-sudo pkg-build-all
    sudo ./scripts/image/create-sd-card-simple.sh
    @echo "Returning ownership of ~/mdma-images to $USER..."
    sudo chown -R "$USER":"$USER" ~/mdma-images

# Clean cached image artifacts so the next create-image pulls fresh packages.
# void-mklive caches the platformfs tarball and xbps packages, which can mask
# updated beacon/MDMA packages from the local repo. Run this when you've
# rebuilt packages but `beacon --version` on a freshly-flashed Pi still shows
# the old hash.
[group('image')]
clean-image: confirm-sudo
    @echo "Removing cached platformfs tarballs..."
    sudo rm -fv ~/mdma-images/void-mklive/void-rpi-aarch64-PLATFORMFS-*.tar.xz
    @echo "Removing cached MDMA packages from xbps cache..."
    sudo rm -fv ~/mdma-images/void-mklive/xbps-cache/aarch64/beacon-*.xbps \
                ~/mdma-images/void-mklive/xbps-cache/aarch64/beacon-*.xbps.sig2 \
                ~/mdma-images/void-mklive/xbps-cache/aarch64/mdma-*.xbps \
                ~/mdma-images/void-mklive/xbps-cache/aarch64/mdma-*.xbps.sig2
    @echo "Removing cached system packages (kernel, base, firmware) to prevent boot drift..."
    sudo rm -fv ~/mdma-images/void-mklive/xbps-cache/aarch64/rpi-kernel-*.xbps \
                ~/mdma-images/void-mklive/xbps-cache/aarch64/rpi-kernel-*.xbps.sig2 \
                ~/mdma-images/void-mklive/xbps-cache/aarch64/rpi5-kernel-*.xbps \
                ~/mdma-images/void-mklive/xbps-cache/aarch64/rpi5-kernel-*.xbps.sig2 \
                ~/mdma-images/void-mklive/xbps-cache/aarch64/rpi-base-*.xbps \
                ~/mdma-images/void-mklive/xbps-cache/aarch64/rpi-base-*.xbps.sig2 \
                ~/mdma-images/void-mklive/xbps-cache/aarch64/rpi-firmware-*.xbps \
                ~/mdma-images/void-mklive/xbps-cache/aarch64/rpi-firmware-*.xbps.sig2
    @echo "Image cache cleaned. Next 'just create-image' will rebuild platformfs with fresh packages."

# Network scanning recipes for finding Raspberry Pi

# Scan network for Raspberry Pi devices
pi-scan:
    #!/usr/bin/env bash
    set -euo pipefail

    echo "🔍 Scanning for Raspberry Pi devices on network..."
    echo ""

    # Get local network range
    NETWORK=$(ip route | grep default | awk '{print $3}' | cut -d. -f1-3)

    if [ -z "$NETWORK" ]; then
        echo "❌ Could not detect network range"
        exit 1
    fi

    echo "Network: $NETWORK.0/24"
    echo ""

    # Check if nmap is installed
    if ! command -v nmap &> /dev/null; then
        echo "❌ nmap not found. Install it with:"
        echo "   sudo pacman -S nmap"
        exit 1
    fi

    echo "Scanning... (this takes ~30 seconds)"
    echo ""

    # Scan for devices and filter for Raspberry Pi
    sudo nmap -sn $NETWORK.0/24 | grep -B 2 "Raspberry\|DC:A6:32\|B8:27:EB\|E4:5F:01" || {
        echo "❌ No Raspberry Pi devices found"
        echo ""
        echo "Make sure:"
        echo "  - Pi is powered on"
        echo "  - Ethernet cable is connected"
        echo "  - Pi has had 60 seconds to boot"
        exit 1
    }

    echo ""
    echo "💡 To connect:"
    echo "   ssh root@<IP>"
    echo "   Password: voidlinux"

# Quick scan showing all devices (faster, less detailed)
pi-scan-quick:
    #!/usr/bin/env bash
    set -euo pipefail

    echo "🔍 Quick network scan..."
    echo ""

    NETWORK=$(ip route | grep default | awk '{print $3}' | cut -d. -f1-3)

    if [ -z "$NETWORK" ]; then
        echo "❌ Could not detect network range"
        exit 1
    fi

    # Use arp-scan if available (faster)
    if command -v arp-scan &> /dev/null; then
        sudo arp-scan --localnet | grep -i "raspberry\|b8:27:eb\|dc:a6:32\|e4:5f:01" || {
            echo "No Raspberry Pi found"
            exit 1
        }
    else
        echo "Install arp-scan for faster scanning:"
        echo "  sudo pacman -S arp-scan"
        echo ""
        echo "Using nmap instead..."
        just pi-scan
    fi

# SSH into the provisioned Pi (mdma-johlyroger.local)
pi-ssh:
    ssh -4 admin@mdma-johlyroger.local

# SSH into the unprovisioned beacon Pi (welcome-to-mdma.local)
pi-ssh-beacon:
    ssh -4 root@welcome-to-mdma.local

# Authorize the mdma_pi SSH key on the beacon Pi (welcome-to-mdma.local)
# Enables passwordless SSH access for scripts after first-time setup
beacon-authorize-key:
    #!/usr/bin/env bash
    set -euo pipefail
    HOST="welcome-to-mdma.local"
    PASS="${PI_PASSWORD:-voidlinux}"
    PUBKEY="$HOME/.ssh/mdma_pi.pub"
    if [ ! -f "$PUBKEY" ]; then
        echo "ERROR: $PUBKEY not found" >&2
        exit 1
    fi
    echo "Authorizing $PUBKEY on $HOST..."
    sshpass -p "$PASS" ssh -4 -o StrictHostKeyChecking=no "root@${HOST}" \
        "mkdir -p /root/.ssh && chmod 700 /root/.ssh"
    sshpass -p "$PASS" scp -4 -o StrictHostKeyChecking=no "$PUBKEY" "root@${HOST}:/tmp/mdma_pi.pub"
    sshpass -p "$PASS" ssh -4 -o StrictHostKeyChecking=no "root@${HOST}" \
        "cat /tmp/mdma_pi.pub >> /root/.ssh/authorized_keys && chmod 600 /root/.ssh/authorized_keys && rm /tmp/mdma_pi.pub"
    echo "Key authorized. Testing connection..."
    ssh -4 -i "$HOME/.ssh/mdma_pi" -o StrictHostKeyChecking=no "root@${HOST}" echo "Key auth works!"

# Scan and auto-connect to first found Pi
pi-connect:
    #!/usr/bin/env bash
    set -euo pipefail

    echo "🔍 Finding Raspberry Pi..."

    NETWORK=$(ip route | grep default | awk '{print $3}' | cut -d. -f1-3)

    if ! command -v nmap &> /dev/null; then
        echo "❌ nmap not found. Install: sudo pacman -S nmap"
        exit 1
    fi

    # Scan and extract IP
    PI_IP=$(sudo nmap -sn $NETWORK.0/24 | grep -B 2 "Raspberry\|DC:A6:32\|B8:27:EB\|E4:5F:01" | grep "Nmap scan report" | head -1 | awk '{print $5}')

    if [ -z "$PI_IP" ]; then
        echo "❌ No Raspberry Pi found"
        exit 1
    fi

    echo "✅ Found Pi at: $PI_IP"
    echo ""
    echo "Connecting... (password: voidlinux)"
    echo ""

    ssh root@$PI_IP

# Check if specific IP is a Raspberry Pi
pi-check IP:
    #!/usr/bin/env bash
    set -euo pipefail

    echo "🔍 Checking {{IP}}..."
    echo ""

    if ! command -v nmap &> /dev/null; then
        echo "❌ nmap not found. Install: sudo pacman -S nmap"
        exit 1
    fi

    # Check if host is up
    if ! ping -c 1 -W 1 {{IP}} &> /dev/null; then
        echo "❌ Host {{IP}} is not responding"
        exit 1
    fi

    echo "Host is up, checking details..."
    echo ""

    # Get MAC and manufacturer
    sudo nmap -sn {{IP}} | grep -A 1 "{{IP}}"

    echo ""
    echo "💡 To connect:"
    echo "   ssh root@{{IP}}"

# Show network scanning help
pi-scan-help:
    @echo "📡 Network Scanning Commands"
    @echo ""
    @echo "Find Raspberry Pi on your network:"
    @echo ""
    @echo "  just pi-scan           # Full scan (recommended, ~30s)"
    @echo "  just pi-scan-quick     # Quick scan (if arp-scan installed)"
    @echo "  just pi-connect        # Find and auto-connect"
    @echo "  just pi-check <IP>     # Check if specific IP is a Pi"
    @echo ""
    @echo "Installation:"
    @echo "  sudo pacman -S nmap         # Required"
    @echo "  sudo pacman -S arp-scan     # Optional (faster scanning)"
    @echo ""
    @echo "Troubleshooting:"
    @echo "  - Make sure Pi is powered on"
    @echo "  - Wait 60 seconds after power-on"
    @echo "  - Use ethernet (WiFi not configured yet)"
    @echo "  - Check router's DHCP leases"
    @echo ""
    @echo "Default credentials:"
    @echo "  Username: root"
    @echo "  Password: voidlinux"

# Monitor for Pi appearing on network
pi-wait:
    #!/usr/bin/env bash
    set -euo pipefail

    echo "⏳ Waiting for Raspberry Pi to appear on network..."
    echo "   (Press Ctrl+C to stop)"
    echo ""

    NETWORK=$(ip route | grep default | awk '{print $3}' | cut -d. -f1-3)

    if ! command -v nmap &> /dev/null; then
        echo "❌ nmap not found. Install: sudo pacman -S nmap"
        exit 1
    fi

    COUNT=0
    while true; do
        COUNT=$((COUNT + 1))
        echo "Scan #$COUNT..."

        PI_IP=$(sudo nmap -sn $NETWORK.0/24 | grep -B 2 "Raspberry\|DC:A6:32\|B8:27:EB\|E4:5F:01" | grep "Nmap scan report" | head -1 | awk '{print $5}' || true)

        if [ -n "$PI_IP" ]; then
            echo ""
            echo "✅ Found Pi at: $PI_IP"
            echo ""
            echo "To connect:"
            echo "   ssh root@$PI_IP"
            echo "   Password: voidlinux"
            break
        fi

        sleep 5
    done


# run beacon
[group("run")]
run-beacon:
    cargo polylith cargo --profile dev run --bin beacon

# run console locally
[group("run")]
run-console:
    cargo polylith cargo --profile dev run --bin mdma-console

# Cross-compile console for aarch64 (dev profile workspace)
[group('build')]
console-cross:
    #!/usr/bin/env bash
    set -euo pipefail
    export ZIG_GLOBAL_CACHE_DIR="${XDG_CACHE_HOME:-$HOME/.cache}/zig"
    mkdir -p "$ZIG_GLOBAL_CACHE_DIR"
    echo "Building Console for aarch64..."
    cargo polylith cargo --profile dev zigbuild --release --target aarch64-unknown-linux-gnu.2.38 \
        --bin mdma-console
    echo ""
    echo "Console built!"
    file target/aarch64-unknown-linux-gnu/release/mdma-console
    ls -lh target/aarch64-unknown-linux-gnu/release/mdma-console

# Set up aarch64 PipeWire sysroot for cross-compiling playback
[group('build')]
setup-playback-sysroot:
    #!/usr/bin/env bash
    set -euo pipefail
    if [ -d ".cross/aarch64-sysroot/usr/lib" ]; then
        echo "Sysroot already exists at .cross/aarch64-sysroot/"
        echo "  To recreate, run: rm -rf .cross/aarch64-sysroot && just setup-playback-sysroot"
    else
        ./scripts/ci/setup-cross-sysroot.sh
    fi

# Cross-compile playback server for aarch64
[group('build')]
playback-cross: setup-playback-sysroot
    ./scripts/ci/build-playback.sh

# Cross-compile audio source for aarch64 (needs PipeWire sysroot like playback)
[group('build')]
audio-cross: setup-playback-sysroot
    ./scripts/ci/build-audio.sh

# Cross-compile capture source for aarch64 (production profile; needs the PipeWire sysroot)
[group('build')]
capture-cross: setup-playback-sysroot
    bash ./scripts/ci/build-capture.sh

# Cross-compile library service for aarch64 (dev profile workspace)
[group('build')]
library-cross:
    #!/usr/bin/env bash
    set -euo pipefail
    export ZIG_GLOBAL_CACHE_DIR="${XDG_CACHE_HOME:-$HOME/.cache}/zig"
    mkdir -p "$ZIG_GLOBAL_CACHE_DIR"
    echo "Building Library for aarch64..."
    cargo polylith cargo --profile dev zigbuild --release --target aarch64-unknown-linux-gnu.2.38 \
        --bin mdma-library
    echo ""
    echo "Library built!"
    file target/aarch64-unknown-linux-gnu/release/mdma-library
    ls -lh target/aarch64-unknown-linux-gnu/release/mdma-library

# Internal: the one host guard every deploy-* recipe runs first (before the cross build)
[group('dev')]
[positional-arguments]
_check-deploy-host recipe host *flags:
    @bash scripts/deploy/check-host.sh "$@"

# Internal: deploy a standard MDMA service to the provisioned Pi
[group('dev')]
_deploy-svc svc bin host flags *extra_scp: (_check-deploy-host "deploy-" + trim_start_match(svc, "mdma-") host flags)
    #!/usr/bin/env bash
    set -euo pipefail
    HOST={{quote(host)}}
    BINARY="target/aarch64-unknown-linux-gnu/release/{{bin}}"
    RUN_SCRIPT="void-packages/srcpkgs/{{svc}}/files/{{svc}}/run"
    POST_INSTALL="scripts/deploy/post-install-{{svc}}.sh"

    echo "Deploying {{svc}} to $HOST..."

    # Upload binary, run script, and any extra files
    SSH_OPTS=({{deploy_ssh_opts}})
    scp "${SSH_OPTS[@]}" "$BINARY" "$RUN_SCRIPT" {{extra_scp}} "admin@${HOST}:/tmp/"

    ssh "${SSH_OPTS[@]}" "admin@${HOST}" 'sudo sv stop {{svc}} 2>/dev/null || true
        sudo mv /tmp/{{bin}} /usr/bin/
        sudo chmod +x /usr/bin/{{bin}}
        sudo mkdir -p /etc/sv/{{svc}}/log /var/log/{{svc}} /run/mdma
        sudo cp /tmp/run /etc/sv/{{svc}}/run
        sudo chmod +x /etc/sv/{{svc}}/run
        printf "#!/bin/sh\nexec svlogd -tt /var/log/{{svc}}\n" | sudo tee /etc/sv/{{svc}}/log/run > /dev/null
        sudo chmod +x /etc/sv/{{svc}}/log/run
        sudo ln -sf /etc/sv/{{svc}} /var/service/{{svc}} 2>/dev/null || true
        for i in 1 2 3 4 5; do sleep 1; [ -d /var/service/{{svc}}/supervise ] && break; done
        sudo sv start {{svc}} 2>/dev/null || true
        sleep 1
        sudo sv status {{svc}} 2>/dev/null || echo "{{svc}}: waiting for runit (check manually)"'

    # Run post-install hook if it exists
    if [ -f "$POST_INSTALL" ]; then
        echo "Running post-install for {{svc}}..."
        ssh "${SSH_OPTS[@]}" "admin@${HOST}" 'bash -s' < "$POST_INSTALL"
    fi

    echo "{{svc}} deployed!"

# Deploy console to Pi
[group('dev')]
deploy-console host=env_var_or_default("PI_HOST", "") *flags: (_check-deploy-host "deploy-console" host flags) console-cross
    @just _deploy-svc mdma-console mdma-console {{quote(host)}} {{quote(flags)}}

# Deploy library to Pi
[group('dev')]
deploy-library host=env_var_or_default("PI_HOST", "") *flags: (_check-deploy-host "deploy-library" host flags) library-cross
    @just _deploy-svc mdma-library mdma-library {{quote(host)}} {{quote(flags)}}

# Deploy playback to Pi
[group('dev')]
deploy-playback host=env_var_or_default("PI_HOST", "") *flags: (_check-deploy-host "deploy-playback" host flags) playback-cross
    @just _deploy-svc mdma-playback mdma-playback {{quote(host)}} {{quote(flags)}}

# Deploy audio source to Pi
[group('dev')]
deploy-audio host=env_var_or_default("PI_HOST", "") *flags: (_check-deploy-host "deploy-audio" host flags) audio-cross
    @just _deploy-svc mdma-audio mdma-audio {{quote(host)}} {{quote(flags)}} "void-packages/srcpkgs/mdma-audio/files/rootfs/usr/share/pipewire/pipewire.conf.d/10-mdma-rates.conf" "void-packages/srcpkgs/mdma-audio/files/rootfs/usr/libexec/mdma/apply-pipewire-rates"

# Deploy capture source to Pi
[group('dev')]
deploy-capture host=env_var_or_default("PI_HOST", "") *flags: (_check-deploy-host "deploy-capture" host flags) capture-cross
    @just _deploy-svc mdma-capture mdma-capture {{quote(host)}} {{quote(flags)}}

# Cross-compile gateway for aarch64 (dev profile workspace)
[group('build')]
gateway-cross:
    #!/usr/bin/env bash
    set -euo pipefail
    export ZIG_GLOBAL_CACHE_DIR="${XDG_CACHE_HOME:-$HOME/.cache}/zig"
    mkdir -p "$ZIG_GLOBAL_CACHE_DIR"
    echo "Building Gateway for aarch64..."
    cargo polylith cargo --profile dev zigbuild --release --target aarch64-unknown-linux-gnu.2.38 \
        --bin mdma-gateway
    echo ""
    echo "Gateway built!"
    file target/aarch64-unknown-linux-gnu/release/mdma-gateway
    ls -lh target/aarch64-unknown-linux-gnu/release/mdma-gateway

# Cross-compile acid service for aarch64 (production profile, file-backed fact-store)
[group('build')]
acid-cross:
    #!/usr/bin/env bash
    set -euo pipefail
    export ZIG_GLOBAL_CACHE_DIR="${XDG_CACHE_HOME:-$HOME/.cache}/zig"
    mkdir -p "$ZIG_GLOBAL_CACHE_DIR"
    echo "Building Acid for aarch64 (production profile, file-backed fact-store)..."
    cargo polylith cargo --profile production zigbuild --release --target aarch64-unknown-linux-gnu.2.38 \
        --bin mdma-acid
    echo ""
    echo "Acid built!"
    file target/aarch64-unknown-linux-gnu/release/mdma-acid
    ls -lh target/aarch64-unknown-linux-gnu/release/mdma-acid

# Cross-compile the PcmHash benchmark example for aarch64 (production profile)
[group('build')]
pcm-bench-cross:
    #!/usr/bin/env bash
    set -euo pipefail
    export ZIG_GLOBAL_CACHE_DIR="${XDG_CACHE_HOME:-$HOME/.cache}/zig"
    mkdir -p "$ZIG_GLOBAL_CACHE_DIR"
    echo "Building pcm_bench for aarch64..."
    cargo polylith cargo --profile production zigbuild --release --target aarch64-unknown-linux-gnu.2.38 \
        -p audio-hash --example pcm_bench
    echo ""
    echo "pcm_bench built!"
    file target/aarch64-unknown-linux-gnu/release/examples/pcm_bench
    ls -lh target/aarch64-unknown-linux-gnu/release/examples/pcm_bench

# Cross-compile the spectrum bank timing example for aarch64 (ADR-054 multirate gate)
[group('build')]
spectrum-timing-cross:
    #!/usr/bin/env bash
    set -euo pipefail
    export ZIG_GLOBAL_CACHE_DIR="${XDG_CACHE_HOME:-$HOME/.cache}/zig"
    mkdir -p "$ZIG_GLOBAL_CACHE_DIR"
    echo "Building spectrum_timing for aarch64..."
    cargo polylith cargo --profile production zigbuild --release --target aarch64-unknown-linux-gnu.2.38 \
        -p waveform --example spectrum_timing
    echo ""
    echo "spectrum_timing built!"
    file target/aarch64-unknown-linux-gnu/release/examples/spectrum_timing
    ls -lh target/aarch64-unknown-linux-gnu/release/examples/spectrum_timing

# Stage-by-stage cost of folding a replica's facts.jsonl (release, production profile; ADR-030 P6)
[group('test')]
replica-fold-cost path iterations="20" artist="":
    cargo polylith cargo --profile production run --release -p library-projection --example fold_cost -- {{path}} {{iterations}} {{artist}}

# Time end-to-end runs of the release mdma against a copy of a real replica (ADR-030 P6)
[group('test')]
replica-search-timing node="mdma-stage2" artist="" runs="20":
    #!/usr/bin/env bash
    set -euo pipefail
    cargo polylith cargo --profile production build --release --bin mdma
    cargo polylith cargo --profile production build --release -p library-projection --example fold_cost
    MDMA=target/release/mdma
    SRC="${XDG_CACHE_HOME:-$HOME/.cache}/mdma/nodes/{{node}}"
    ARTIST="{{artist}}"
    if [ -z "$ARTIST" ]; then
        ARTIST=$(target/release/examples/fold_cost "$SRC/facts.jsonl" 1 | sed -n 's/^artist filter: //p')
    fi
    # Work on a copy so the real cache is never touched, and so the background sync
    # throttle sees a fresh attempt (no detached sync lands in the timings).
    TMP=$(mktemp -d)
    trap 'rm -rf "$TMP"' EXIT
    mkdir -p "$TMP/mdma/nodes"
    cp -r "$SRC" "$TMP/mdma/nodes/{{node}}"
    META="$TMP/mdma/nodes/{{node}}/meta.json"
    export XDG_CACHE_HOME="$TMP"
    unset MDMA_FACTS
    # synced_at and last_attempt both become "now", so the replica reads as freshly
    # synced and the staleness note stays normal.
    refresh() {
        now=$(date +%s)
        sed -i -E "s/\"(last_attempt|synced_at)\": *[0-9]+/\"\1\": $now/" "$META"
    }
    stats() {
        sort -n | awk -v n="{{runs}}" '{ v[NR]=$1 }
            END { p50=int((n*50+99)/100); p95=int((n*95+99)/100);
                  printf "  p50 %.1f ms   p95 %.1f ms\n", v[p50]/1e6, v[p95]/1e6 }'
    }
    echo "mdma: $("$MDMA" --version)   node: {{node}}   artist: $ARTIST   runs: {{runs}}"
    echo "replica: $(wc -l < "$SRC/facts.jsonl") lines, $(wc -c < "$SRC/facts.jsonl") bytes"
    echo "search --artist:"
    for _ in $(seq {{runs}}); do
        refresh
        s=$(date +%s%N)
        "$MDMA" --node {{node}} --facts=replica search --artist "$ARTIST" > /dev/null
        e=$(date +%s%N)
        echo $((e - s))
    done | stats
    echo "search --artist | view --title -:"
    for _ in $(seq {{runs}}); do
        refresh
        s=$(date +%s%N)
        "$MDMA" --node {{node}} --facts=replica search --artist "$ARTIST" \
            | "$MDMA" --node {{node}} --facts=replica view --title - > /dev/null
        e=$(date +%s%N)
        echo $((e - s))
    done | stats

# Cross-compile bandcamp for aarch64 (dev profile workspace)
[group('build')]
bandcamp-cross:
    #!/usr/bin/env bash
    set -euo pipefail
    export ZIG_GLOBAL_CACHE_DIR="${XDG_CACHE_HOME:-$HOME/.cache}/zig"
    mkdir -p "$ZIG_GLOBAL_CACHE_DIR"
    echo "Building Bandcamp for aarch64..."
    cargo polylith cargo --profile dev zigbuild --release --target aarch64-unknown-linux-gnu.2.38 \
        --bin mdma-bandcamp
    echo ""
    echo "Bandcamp built!"
    file target/aarch64-unknown-linux-gnu/release/mdma-bandcamp
    ls -lh target/aarch64-unknown-linux-gnu/release/mdma-bandcamp

# Deploy gateway to Pi (single external TCP port)
[group('dev')]
deploy-gateway host=env_var_or_default("PI_HOST", "") *flags: (_check-deploy-host "deploy-gateway" host flags) gateway-cross
    @just _deploy-svc mdma-gateway mdma-gateway {{quote(host)}} {{quote(flags)}}

# Cross-compile CLI for aarch64 (dev profile workspace)
[group('build')]
cli-cross:
    #!/usr/bin/env bash
    set -euo pipefail
    export ZIG_GLOBAL_CACHE_DIR="${XDG_CACHE_HOME:-$HOME/.cache}/zig"
    mkdir -p "$ZIG_GLOBAL_CACHE_DIR"
    echo "Building CLI for aarch64..."
    cargo polylith cargo --profile dev zigbuild --release --target aarch64-unknown-linux-gnu.2.38 \
        --bin mdma
    echo ""
    echo "CLI built!"
    file target/aarch64-unknown-linux-gnu/release/mdma
    ls -lh target/aarch64-unknown-linux-gnu/release/mdma

# Cross-compile mdma + mdma-tui for portable Linux x86_64 (old glibc, release tarball)
[group('build')]
cli-linux-portable glibc="2.31":
    #!/usr/bin/env bash
    set -euo pipefail
    export ZIG_GLOBAL_CACHE_DIR="${XDG_CACHE_HOME:-$HOME/.cache}/zig"
    mkdir -p "$ZIG_GLOBAL_CACHE_DIR"
    # Target == host, so cargo-zigbuild sets target-applies-to-host=false (via
    # cargo's nightly channel override) to keep its zig linker off build
    # scripts. Host artifacts then ignore devenv's
    # CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER and fall back to `cc` plus
    # rustc's self-contained rust-lld, whose nix wrapper is broken (unsubstituted
    # @mktemp@, hit because devenv sets NIX_LD_USE_RESPONSE_FILE=1). Point the
    # host linker at devenv's linker, as in every other x86_64 build.
    # cargo-zigbuild keeps a CARGO_TARGET_*_LINKER that is already set, so the
    # devenv one must be unset or the target links against nix glibc.
    export CARGO_UNSTABLE_HOST_CONFIG=true
    export CARGO_HOST_LINKER="${CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER:?run inside devenv shell}"
    unset CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER
    echo "Building mdma + mdma-tui for x86_64 (glibc {{glibc}})..."
    cargo polylith cargo --profile dev zigbuild --release \
        --target x86_64-unknown-linux-gnu.{{glibc}} --bin mdma --bin mdma-tui
    echo ""
    file target/x86_64-unknown-linux-gnu/release/mdma target/x86_64-unknown-linux-gnu/release/mdma-tui
    ls -lh target/x86_64-unknown-linux-gnu/release/mdma target/x86_64-unknown-linux-gnu/release/mdma-tui

# Deploy CLI (mdma) to Pi - installs as /usr/bin/mdma, no service required
[group('dev')]
deploy-cli host=env_var_or_default("PI_HOST", "") *flags: (_check-deploy-host "deploy-cli" host flags) cli-cross
    #!/usr/bin/env bash
    set -euo pipefail

    HOST={{quote(host)}}
    BINARY="target/aarch64-unknown-linux-gnu/release/mdma"

    echo "Deploying mdma CLI to $HOST..."

    SSH_OPTS=({{deploy_ssh_opts}})
    scp "${SSH_OPTS[@]}" "$BINARY" "admin@${HOST}:/tmp/"

    ssh "${SSH_OPTS[@]}" "admin@${HOST}" 'sudo mv /tmp/mdma /usr/bin/mdma
        sudo chmod +x /usr/bin/mdma
        mdma --version'

    echo ""
    echo "CLI deployed! Run: mdma --help"

# Deploy bandcamp service to Pi (includes conf file)
[group('dev')]
deploy-bandcamp host=env_var_or_default("PI_HOST", "") *flags: (_check-deploy-host "deploy-bandcamp" host flags) bandcamp-cross
    @just _deploy-svc mdma-bandcamp mdma-bandcamp {{quote(host)}} {{quote(flags)}} "void-packages/srcpkgs/mdma-bandcamp/files/rootfs/etc/mdma/bandcamp.conf.example"

# Deploy acid service to Pi
[group('dev')]
deploy-acid host=env_var_or_default("PI_HOST", "") *flags: (_check-deploy-host "deploy-acid" host flags) acid-cross
    @just _deploy-svc mdma-acid mdma-acid {{quote(host)}} {{quote(flags)}}

# Cross-compile admin service for aarch64 (dev profile workspace)
[group('build')]
admin-cross:
    #!/usr/bin/env bash
    set -euo pipefail
    export ZIG_GLOBAL_CACHE_DIR="${XDG_CACHE_HOME:-$HOME/.cache}/zig"
    mkdir -p "$ZIG_GLOBAL_CACHE_DIR"
    echo "Building Admin for aarch64..."
    cargo polylith cargo --profile dev zigbuild --release --target aarch64-unknown-linux-gnu.2.38 \
        --bin mdma-admin
    echo ""
    echo "Admin built!"
    file target/aarch64-unknown-linux-gnu/release/mdma-admin
    ls -lh target/aarch64-unknown-linux-gnu/release/mdma-admin

# Deploy admin service to Pi
[group('dev')]
deploy-admin host=env_var_or_default("PI_HOST", "") *flags: (_check-deploy-host "deploy-admin" host flags) admin-cross
    @just _deploy-svc mdma-admin mdma-admin {{quote(host)}} {{quote(flags)}}

# Cross-compile USB service for aarch64 (dev profile workspace)
[group('build')]
usb-cross:
    #!/usr/bin/env bash
    set -euo pipefail
    export ZIG_GLOBAL_CACHE_DIR="${XDG_CACHE_HOME:-$HOME/.cache}/zig"
    mkdir -p "$ZIG_GLOBAL_CACHE_DIR"
    echo "Building USB for aarch64..."
    cargo polylith cargo --profile dev zigbuild --release --target aarch64-unknown-linux-gnu.2.38 \
        --bin mdma-usb
    echo ""
    echo "USB built!"
    file target/aarch64-unknown-linux-gnu/release/mdma-usb
    ls -lh target/aarch64-unknown-linux-gnu/release/mdma-usb

# Deploy USB service to Pi
[group('dev')]
deploy-usb host=env_var_or_default("PI_HOST", "") *flags: (_check-deploy-host "deploy-usb" host flags) usb-cross
    @just _deploy-svc mdma-usb mdma-usb {{quote(host)}} {{quote(flags)}}

# Cross-compile TUI for aarch64 (dev profile workspace)
[group('build')]
tui-cross:
    #!/usr/bin/env bash
    set -euo pipefail
    export ZIG_GLOBAL_CACHE_DIR="${XDG_CACHE_HOME:-$HOME/.cache}/zig"
    mkdir -p "$ZIG_GLOBAL_CACHE_DIR"
    echo "Building TUI for aarch64..."
    cargo polylith cargo --profile dev zigbuild --release --target aarch64-unknown-linux-gnu.2.38 \
        --bin mdma-tui
    echo ""
    echo "TUI built!"
    file target/aarch64-unknown-linux-gnu/release/mdma-tui
    ls -lh target/aarch64-unknown-linux-gnu/release/mdma-tui

# Deploy TUI (mdma-tui) to Pi - installs as /usr/bin/mdma-tui, no service required
[group('dev')]
deploy-tui host=env_var_or_default("PI_HOST", "") *flags: (_check-deploy-host "deploy-tui" host flags) tui-cross
    #!/usr/bin/env bash
    set -euo pipefail

    HOST={{quote(host)}}
    BINARY="target/aarch64-unknown-linux-gnu/release/mdma-tui"

    echo "Deploying mdma-tui to $HOST..."

    SSH_OPTS=({{deploy_ssh_opts}})
    scp "${SSH_OPTS[@]}" "$BINARY" "admin@${HOST}:/tmp/"

    ssh "${SSH_OPTS[@]}" "admin@${HOST}" 'sudo mv /tmp/mdma-tui /usr/bin/mdma-tui
        sudo chmod +x /usr/bin/mdma-tui
        mdma-tui --help 2>&1 | head -1 || true'

    echo ""
    echo "TUI deployed! Run: mdma-tui --help"
