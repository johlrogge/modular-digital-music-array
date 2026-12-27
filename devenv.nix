{ pkgs, lib, config, inputs, ... }:

let
  # When CI=true is set (GitHub Actions does this automatically),
  # the dev-only packages below are excluded from the shell closure.
  # CI then gets exactly what nix/ci-base.nix declares — see that file.
  isCI = (builtins.getEnv "CI") != "";
in
{
  # The CI base (build/test/package toolchain) is the foundation; the
  # developer shell is "CI base + extras". CI runs with CI=true and gets
  # only the base.
  imports = [ ./nix/ci-base.nix ];

  # Dev-only packages — interactive editor, Pi admin, UX tooling.
  # Excluded in CI to shrink the Nix closure (see `isCI` above).
  packages = with pkgs; lib.optionals (!isCI) [
    helix
    bacon
    socat              # For Claude Code sandboxing
    inputs.claude-code-nix.packages.${pkgs.stdenv.hostPlatform.system}.default  # Claude Code from sadjow/claude-code-nix flake
    nmap
    sshpass
    picocom               # Pi serial console (ttyAMA10, 115200) for boot/hang debugging
    gh
    gitflow               # Git-flow branching workflow
    adr-tools             # ADRs in docs/adr (was supplied by metadev)
    # Fixture regeneration for components/audio_hash/testdata/pcm (ADR-012);
    # flac itself is in nix/ci-base.nix (lossless-encoder tests need it in CI)
    sox
  ] ++ lib.optionals (!isCI && pkgs.stdenv.isLinux) [
    # Bevy (dj-workspace) graphics stack — laptop-only, Linux only.
    # pkg-config and alsa-lib are already in ci-base.nix; do not duplicate.
    systemd          # provides libudev (required by libudev-sys build dep of gilrs/bevy)
    vulkan-loader
    vulkan-tools
    libxkbcommon
    wayland
    wayland-protocols
    xorg.libX11
    xorg.libXcursor
    xorg.libXi
    xorg.libXrandr
    # Headless browser for `just console-measure-upnext` (#274): driven over DevTools from Deno.
    chromium
  ];

  # Pi service sockets — available in every devenv shell automatically
  # MDMA_NODE identifies the target Pi; gateway and event gateway are derived from it.
  # Default is the test Pi; production needs `--production` at deploy (scripts/deploy/check-host.sh).
  # ssh authenticates through the ssh agent: no key path is set here.
  env.MDMA_NODE            = "mdma-stage2.local";

  # Git hooks
  git-hooks.hooks = {
    rustfmt.enable = true;
  };

  # Shell scripts for things that aren't in mdma-cli (Pi administration via SSH).
  # mdma itself is on PATH via enterShell — use it directly for all library/playback commands.
  scripts = {
    # Regenerate shell completion scripts for the locally built `mdma` binary
    # into $DEVENV_STATE/completions (_mdma for zsh, mdma.bash, mdma.fish).
    # Completion is dynamic (the script calls back into the binary), so the
    # files only need regenerating when the binary changes.
    mdma-completions.exec = ''
      set -euo pipefail
      root="''${MDMA_PROJECT_ROOT:-$PWD}"
      bin="$root/target/debug/mdma"
      dir="''${DEVENV_STATE:-$root/.devenv/state}/completions"
      if [ ! -x "$bin" ]; then
        echo "mdma-completions: $bin not built — run: cargo polylith cargo --profile dev build --bin mdma" >&2
        exit 1
      fi
      mkdir -p "$dir"
      # Skip when up to date, unless forced with --force
      if [ "''${1:-}" != "--force" ] && [ -f "$dir/_mdma" ] && [ "$dir/_mdma" -nt "$bin" ]; then
        exit 0
      fi
      "$bin" generate-completions zsh  > "$dir/_mdma.tmp"     && mv "$dir/_mdma.tmp" "$dir/_mdma"
      "$bin" generate-completions bash > "$dir/mdma.bash.tmp" && mv "$dir/mdma.bash.tmp" "$dir/mdma.bash"
      "$bin" generate-completions fish > "$dir/mdma.fish.tmp" && mv "$dir/mdma.fish.tmp" "$dir/mdma.fish"
      echo "mdma completions written to $dir"
    '';

    # Set the iFi DAC (or default sink) volume via wpctl on the Pi
    mdma-volume.exec = ''
      set -euo pipefail
      vol="''${1:-1.0}"
      echo "Setting sink volume to $vol on $MDMA_NODE"
      ssh -4 "admin@$MDMA_NODE" \
        "sudo -u _pipewire PIPEWIRE_RUNTIME_DIR=/run/pipewire wpctl set-volume @DEFAULT_AUDIO_SINK@ $vol"
    '';

    # Show service reachability and current PipeWire stream on the Pi
    mdma-status.exec = ''
      echo "Pi: $MDMA_NODE"
      echo ""
      # Check gateway (single external port)
      nc -z -w2 "$MDMA_NODE" 5555 2>/dev/null \
        && echo "  ✓ gateway  :5555" \
        || echo "  ✗ gateway  :5555 (unreachable)"
      # Check console
      nc -z -w2 "$MDMA_NODE" 80 2>/dev/null \
        && echo "  ✓ console  :80" \
        || echo "  ✗ console  :80   (unreachable)"
      echo ""
      # Services via gateway
      if nc -z -w2 "$MDMA_NODE" 5555 2>/dev/null; then
        echo "Library:"
        mdma status 2>/dev/null | sed 's/^/  /' || echo "  (unreachable)"
        echo ""
        echo "Sources:"
        mdma source list 2>/dev/null | sed 's/^/  /' || echo "  (none)"
      fi
      echo ""
      echo "PipeWire stream:"
      ssh -4 "admin@$MDMA_NODE" \
        "sudo -u _pipewire PIPEWIRE_RUNTIME_DIR=/run/pipewire wpctl status 2>/dev/null" \
        | grep -E 'Sink|Stream|mdma|vol' | sed 's/^/  /'
    '';
  };

  # Local dev service stack — launched by `devenv up`
  tasks."mdma:setup" = {
    exec = ''
      rm -f /tmp/mdma-dev/run/*.sock
      mkdir -p /tmp/mdma-dev/run/sources /tmp/mdma-dev/music/inbox /tmp/mdma-dev/music/blobs /tmp/mdma-dev/metadata
      echo "Building all services..."
      cargo polylith cargo --profile dev build --release \
           --bin mdma-acid --bin mdma-library --bin mdma-playback --bin mdma-gateway --bin mdma-console 2>/dev/null \
        || echo "One or more services failed to build — run: cargo polylith cargo --profile dev build --bin <name>"
    '';
    before = [ "devenv:processes:mdma-acid" ];
  };

  processes = {
    mdma-acid = {
      exec = "target/release/mdma-acid --metadata-dir /tmp/mdma-dev/metadata --socket ipc:///tmp/mdma-dev/run/acid.sock";
      process-compose = {
        readiness_probe = {
          exec.command = "test -S /tmp/mdma-dev/run/acid.sock";
          initial_delay_seconds = 1;
          period_seconds = 1;
        };
      };
    };

    mdma-library = {
      exec = "target/release/mdma-library --music-dir /tmp/mdma-dev/music --metadata-dir /tmp/mdma-dev/metadata --socket ipc:///tmp/mdma-dev/run/library.sock --acid-socket ipc:///tmp/mdma-dev/run/acid.sock";
      process-compose = {
        depends_on.mdma-acid.condition = "process_healthy";
        readiness_probe = {
          exec.command = "test -S /tmp/mdma-dev/run/library.sock";
          initial_delay_seconds = 1;
          period_seconds = 1;
        };
      };
    };

    mdma-playback = {
      exec = "target/release/mdma-playback --socket ipc:///tmp/mdma-dev/run/playback.sock --event-socket ipc:///tmp/mdma-dev/run/events.sock --acid-socket ipc:///tmp/mdma-dev/run/acid.sock --queue-file /tmp/mdma-dev/music/queue.json";
      process-compose = {
        depends_on.mdma-acid.condition = "process_healthy";
        readiness_probe = {
          exec.command = "test -S /tmp/mdma-dev/run/playback.sock";
          initial_delay_seconds = 1;
          period_seconds = 1;
        };
      };
    };

    mdma-gateway = {
      exec = "target/release/mdma-gateway --listen tcp://127.0.0.1:5555 --library-socket ipc:///tmp/mdma-dev/run/library.sock --playback-socket ipc:///tmp/mdma-dev/run/playback.sock --acid-socket ipc:///tmp/mdma-dev/run/acid.sock --event-listen tcp://127.0.0.1:5556 --event-source ipc:///tmp/mdma-dev/run/events.sock --sources-dir /tmp/mdma-dev/run/sources";
      process-compose = {
        depends_on.mdma-library.condition = "process_healthy";
        depends_on.mdma-playback.condition = "process_healthy";
        readiness_probe = {
          exec.command = "nc -z 127.0.0.1 5555";
          initial_delay_seconds = 1;
          period_seconds = 1;
        };
      };
    };

    mdma-console = {
      exec = "target/release/mdma-console --port 3000 --library-socket ipc:///tmp/mdma-dev/run/library.sock --gateway tcp://127.0.0.1:5555 --event-socket tcp://127.0.0.1:5556 --music-root /tmp/mdma-dev/music";
      process-compose = {
        depends_on.mdma-gateway.condition = "process_healthy";
      };
    };
  };

  # Shell hook — sets MDMA_PROJECT_ROOT to the live checkout, builds mdma-cli,
  # and adds target/debug to PATH so `mdma` works directly in the shell.
  enterShell = ''
    # Must be set here (not via env.*) so it points to the live checkout,
    # not the read-only Nix store copy that toString ./. would produce.
    export MDMA_PROJECT_ROOT="$PWD"

    echo "MDMA Development Environment"
    echo "Rust: $(rustc --version)"
    echo "Zig:  $(zig version)"
    echo ""
    echo "Pi: $MDMA_NODE"
    echo "  gateway  tcp://$MDMA_NODE:5555"
    echo ""

    # Build mdma-cli and mdma-tui, expose via target/debug on PATH
    # Skip in CI — the build is wasted work there (~30s) — and on JS-only
    # branches, which build no Rust (MDMA_NO_CLI_BUILD=1, CLAUDE.md)
    if [ -z "''${CI:-}" ] && [ -z "''${MDMA_NO_CLI_BUILD:-}" ]; then
      cargo polylith cargo --profile dev build -q --bin mdma 2>/dev/null \
        && cargo polylith cargo --profile dev build -q --bin mdma-tui 2>/dev/null \
        && export PATH="$MDMA_PROJECT_ROOT/target/debug:$PATH" \
        && echo "mdma CLI + TUI ready (gateway mode)" \
        || echo "mdma CLI/TUI not built — run: cargo polylith cargo --profile dev build --bin mdma"
      # Write completion scripts (zsh/bash/fish) to $DEVENV_STATE/completions
      mdma-completions >/dev/null 2>&1 || true
      if [ -n "''${BASH_VERSION:-}" ] && [ -f "$DEVENV_STATE/completions/mdma.bash" ]; then
        source "$DEVENV_STATE/completions/mdma.bash" 2>/dev/null || true
      fi
      echo "zsh completion: fpath=($DEVENV_STATE/completions \$fpath); autoload -Uz _mdma && compdef _mdma mdma"
    fi

    echo ""
    echo "Commands:  mdma --help | mdma-tui"
    echo "           mdma source list | mdma source <name> sync|status|downloads"
    echo "           mdma-volume <0-1>  mdma-status"
    echo "           just --list"

    ${lib.optionalString pkgs.stdenv.isLinux ''
      # Bevy runtime dlopen path — vulkan/wayland/xkbcommon loaded at runtime.
      # Gated to Linux dev (CI check: CI env var is set by GitHub Actions).
      if [ -z "''${CI:-}" ]; then
        export LD_LIBRARY_PATH="${lib.makeLibraryPath (with pkgs; [ vulkan-loader libxkbcommon wayland ])}:''${LD_LIBRARY_PATH:-}"
      fi
    ''}
  '';
}
