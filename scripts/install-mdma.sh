#!/usr/bin/env bash
# install-mdma.sh — install the MDMA CLI (mdma) and TUI (mdma-tui) from a GitHub release.
#
# Supports macOS arm64 (Apple Silicon) and Linux x86_64 (OS detected automatically).
# Needs only curl, tar and shasum (macOS) or sha256sum (Linux). No gh CLI, no login.
#
# Usage:
#   curl -fsSL https://raw.githubusercontent.com/johlrogge/modular-digital-music-array/master/scripts/install-mdma.sh | bash
#   curl -fsSL .../install-mdma.sh | bash -s v0.40.0
#   curl -fsSL .../install-mdma.sh | bash -s -- v0.55.0 --prefix "$HOME/.local/bin" --node mynode
#   bash install-mdma.sh [vX.Y.Z] [--prefix DIR] [--node NAME]
#
#   No version installs the latest release (resolved once to a concrete tag);
#   vX.Y.Z installs that release.
#   --prefix DIR   install directory (default: /usr/local/bin). Created if missing.
#                  sudo is used only if the directory is not user-writable.
#   --node NAME    after installing, run `mdma node select NAME`. A failure there
#                  only warns; the install still counts.
#
# For a --prefix under $HOME on macOS (or with zsh) that is not on PATH, one line
# marked "# added by mdma installer" is appended to ~/.zprofile (once).
#
# Environment:
#   MDMA_INSTALL_DIR — same as --prefix (the flag wins).
#
# Test hooks (used by scripts/install-mdma.test.ts, never needed otherwise):
#   MDMA_INSTALL_NO_MAIN=1            source the functions without running main
#   MDMA_INSTALL_TEST_LOCAL_BINS=DIR  take mdma and mdma-tui from DIR instead of downloading
#                                     (no checksum is verified; a warning says so)
#   MDMA_INSTALL_TEST_OS / MDMA_INSTALL_TEST_ARCH  stand in for uname -s / uname -m
#
# COMPATIBILITY CONTRACT (keep in sync with .github/workflows/build-and-package.yml
# and RELEASING.md). This script is fetched two ways:
#   - from master (README, "install the latest"), so the master version must be
#     able to install EVERY published tag;
#   - from the tag itself (the console's copy-paste command pins both the script
#     and the version to its own release), so the script AT a tag must accept every
#     flag that the console of that same tag passes (--prefix, --node).
# Caveat: a dev deploy before the version bump has a console that shows the
# previous version, whose script lacks the newer flags; the command it shows then
# fails on the unknown option. Bump first, or test with the master command.
# A release must therefore:
#   - attach assets named mdma-<os>-<arch>.tar.gz
#     (mdma-macos-arm64.tar.gz, mdma-linux-x86_64.tar.gz) plus SHA256SUMS
#     ("<sha256>  <asset name>" lines);
#   - put the binaries `mdma` and `mdma-tui` at the tarball root.
# Changing any of that means teaching this script both the old and new layout.
#
# The whole body is inside functions and main is only invoked on the last line, so a
# truncated `curl | bash` download cannot run a partial script.

set -euo pipefail

REPO="johlrogge/modular-digital-music-array"
PATH_MARKER="# added by mdma installer"

# Set by parse_args.
VERSION_ARG=""
PREFIX=""
NODE=""
# Set while installing, read by print_next_steps.
PATH_LINE_ADDED=0
PATH_LINE_PRESENT=0
NODE_SELECTED=0

die() {
    echo "error: $*" >&2
    exit 1
}

info() {
    echo "==> $*"
}

warn() {
    echo "warning: $*" >&2
}

TMPDIR_WORK=""
cleanup() {
    if [ -n "$TMPDIR_WORK" ] && [ -d "$TMPDIR_WORK" ]; then
        rm -rf "$TMPDIR_WORK"
    fi
}

fetch() {
    # fetch <url> <output file>
    curl --proto '=https' --tlsv1.2 -fsSL -o "$2" "$1"
}

parse_args() {
    # parse_args "$@": fills VERSION_ARG, PREFIX and NODE.
    VERSION_ARG=""
    PREFIX="${MDMA_INSTALL_DIR:-/usr/local/bin}"
    NODE=""
    while [ "$#" -gt 0 ]; do
        case "$1" in
            --prefix)
                [ "$#" -ge 2 ] && [ -n "$2" ] || die "--prefix needs a directory"
                PREFIX="$2"
                shift 2
                ;;
            --prefix=*)
                PREFIX="${1#--prefix=}"
                [ -n "$PREFIX" ] || die "--prefix needs a directory"
                shift
                ;;
            --node)
                [ "$#" -ge 2 ] && [ -n "$2" ] || die "--node needs a node name"
                NODE="$2"
                shift 2
                ;;
            --node=*)
                NODE="${1#--node=}"
                [ -n "$NODE" ] || die "--node needs a node name"
                shift
                ;;
            -h | --help)
                echo "usage: install-mdma.sh [vX.Y.Z] [--prefix DIR] [--node NAME]"
                exit 0
                ;;
            -*)
                die "unknown option: $1 (usage: install-mdma.sh [vX.Y.Z] [--prefix DIR] [--node NAME])"
                ;;
            *)
                [ -z "$VERSION_ARG" ] || die "unexpected argument: $1"
                VERSION_ARG="$1"
                shift
                ;;
        esac
    done
    # A quoted "~/x" reaches us unexpanded; make it the home directory.
    # shellcheck disable=SC2088  # the tilde is matched literally on purpose
    case "$PREFIX" in
        "~") PREFIX="${HOME}" ;;
        "~/"*) PREFIX="${HOME}/${PREFIX#"~/"}" ;;
    esac
}

ensure_path_line() {
    # ensure_path_line <home> <prefix> <PATH value>
    # Appends one marked line to <home>/.zprofile when <prefix> is under <home>,
    # is not on the PATH and the marker is not there yet. Returns 0 if it wrote
    # the line, 1 if there is nothing to do (outside the home directory, or already
    # on the PATH), 2 if it refused (the directory name has characters that cannot
    # be put safely inside the line; it prints the line to add by hand) and 3 if
    # the marked line was added by an earlier run.
    local HOME_DIR="$1" DIR="$2" CURRENT_PATH="$3"
    local FILE="${HOME_DIR}/.zprofile"

    case "$DIR" in
        "${HOME_DIR}"/*) ;;
        *) return 1 ;;
    esac
    case ":${CURRENT_PATH}:" in
        *":${DIR}:"*) return 1 ;;
    esac
    if [ -f "$FILE" ] && grep -qF "$PATH_MARKER" "$FILE"; then
        return 3
    fi
    case "$DIR" in
        *\"* | *\$* | *\`* | *\\* | *$'\n'*)
            echo "Not editing ~/.zprofile: the name of ${DIR} has characters that do not belong in a PATH line."
            echo "Add this line to your shell profile by hand:"
            # shellcheck disable=SC2016  # the $PATH is meant literally
            printf '  export PATH=%q:$PATH\n' "$DIR"
            return 2
            ;;
    esac
    # Written with a literal $HOME so the line survives the home directory moving.
    # shellcheck disable=SC2016  # the $ is meant literally
    printf '\n%s\nexport PATH="$HOME/%s:$PATH"\n' "$PATH_MARKER" "${DIR#"${HOME_DIR}"/}" >>"$FILE"
    return 0
}

print_next_steps() {
    # print_next_steps <install dir> <uname -s> <login shell path, may be empty>
    # Prints instructions only; the one file it may have touched, ~/.zprofile, is
    # handled by ensure_path_line before this.
    local INSTALL_DIR="$1" OS="$2" SHELL_NAME="${3##*/}"
    local CMD="mdma" TUI="mdma-tui"

    echo "Done."
    if [ "$PATH_LINE_ADDED" = 1 ]; then
        echo ""
        echo "Added ${INSTALL_DIR} to your PATH in ~/.zprofile."
        echo "Open a new terminal window, or run this in the current one:"
        echo "  source ~/.zprofile"
        CMD="${INSTALL_DIR}/mdma"
        TUI="${INSTALL_DIR}/mdma-tui"
    else
        case ":${PATH}:" in
            *":${INSTALL_DIR}:"*) ;;
            *)
                CMD="${INSTALL_DIR}/mdma"
                TUI="${INSTALL_DIR}/mdma-tui"
                echo ""
                if [ "$PATH_LINE_PRESENT" = 1 ]; then
                    echo "${INSTALL_DIR} is already added to ~/.zprofile - open a new terminal"
                    echo "(or run: source ~/.zprofile). Until then, use the full path ${CMD}."
                else
                    echo "${INSTALL_DIR} is not on your PATH. Add it, or run ${CMD} by full path."
                fi
                ;;
        esac
    fi

    echo ""
    echo "Next steps:"
    if [ "$NODE_SELECTED" = 1 ]; then
        echo "  ${CMD} ping           # check the node answers"
        echo "  ${TUI}"
    else
        echo "  ${CMD} node select    # find MDMA nodes on the network and remember one"
        echo "  ${CMD} ping"
        echo ""
        echo "'node select' asks you to pick when several nodes are found;"
        echo "'${CMD} node select <name>' picks one directly."
    fi
    echo ""
    echo "Shell completions (optional):"
    echo ""
    case "$SHELL_NAME" in
        bash)
            if [ "$OS" = "Darwin" ]; then
                echo "  (on macOS this needs bash-completion@2, e.g. brew install bash-completion@2)"
            fi
            echo "  mkdir -p ~/.local/share/bash-completion/completions"
            echo "  ${CMD} generate-completions bash > ~/.local/share/bash-completion/completions/mdma"
            ;;
        zsh)
            echo "  mkdir -p ~/.zfunc"
            echo "  ${CMD} generate-completions zsh > ~/.zfunc/_mdma"
            echo ""
            echo "  Then add these two lines to ~/.zshrc if not already present"
            echo "  (before any existing compinit call):"
            echo ""
            echo "  fpath=(~/.zfunc \$fpath)"
            echo "  autoload -Uz compinit && compinit"
            ;;
        fish)
            echo "  mkdir -p ~/.config/fish/completions"
            echo "  ${CMD} generate-completions fish > ~/.config/fish/completions/mdma.fish"
            ;;
        *)
            echo "  Run '${CMD} generate-completions <bash|zsh|fish>' for your shell's completion script."
            ;;
    esac
    echo ""
    echo "Restart your shell afterwards."
}

platform_asset() {
    # platform_asset <uname -s> <uname -m>: prints the asset name or dies.
    case "${1}/${2}" in
        Darwin/arm64) echo "mdma-macos-arm64.tar.gz" ;;
        Darwin/x86_64) die "only Apple Silicon builds today; this Mac has an Intel processor (${1}/${2})" ;;
        Linux/x86_64) echo "mdma-linux-x86_64.tar.gz" ;;
        *) die "no prebuilt binaries for ${1}/${2} (available: macOS Apple Silicon, Linux x86_64). Build from source instead." ;;
    esac
}

resolve_tag() {
    # resolve_tag [requested tag]: prints a concrete vX.Y.Z tag.
    local TAG="${1:-}"
    if [ -z "$TAG" ]; then
        info "Resolving the latest release..." >&2
        local FINAL_URL
        FINAL_URL="$(curl --proto '=https' --tlsv1.2 -fsSLI -o /dev/null -w '%{url_effective}' \
            "https://github.com/${REPO}/releases/latest")" \
            || die "could not resolve the latest release of ${REPO}"
        TAG="${FINAL_URL##*/}"
    fi
    case "$TAG" in
        v[0-9]*) ;;
        *) die "expected a release tag like v0.40.0, got: ${TAG}" ;;
    esac
    echo "$TAG"
}

download_binaries() {
    # download_binaries <tag> <asset> <work dir>: downloads, verifies and unpacks
    # into <work dir>/extract.
    local TAG="$1" ASSET="$2" WORK="$3"
    local BASE_URL="https://github.com/${REPO}/releases/download/${TAG}"

    command -v curl >/dev/null 2>&1 || die "curl not found"
    command -v tar >/dev/null 2>&1 || die "tar not found"

    local SHA_CMD
    if command -v shasum >/dev/null 2>&1; then
        SHA_CMD="shasum -a 256"
    elif command -v sha256sum >/dev/null 2>&1; then
        SHA_CMD="sha256sum"
    else
        die "neither shasum nor sha256sum found"
    fi

    info "Downloading SHA256SUMS..."
    fetch "${BASE_URL}/SHA256SUMS" "${WORK}/SHA256SUMS" \
        || die "could not download ${BASE_URL}/SHA256SUMS (does release ${TAG} exist?)"

    info "Downloading ${ASSET}..."
    fetch "${BASE_URL}/${ASSET}" "${WORK}/${ASSET}" \
        || die "could not download ${BASE_URL}/${ASSET}"

    local EXPECTED ACTUAL
    EXPECTED="$(awk -v f="$ASSET" '$2 == f || $2 == "*" f {print $1; exit}' "${WORK}/SHA256SUMS")"
    [ -n "$EXPECTED" ] || die "${ASSET} is not listed in SHA256SUMS"

    # shellcheck disable=SC2086  # SHA_CMD is a fixed command with a flag
    ACTUAL="$($SHA_CMD "${WORK}/${ASSET}" | awk '{print $1}')"
    if [ "$EXPECTED" != "$ACTUAL" ]; then
        echo "error: checksum mismatch for ${ASSET}" >&2
        echo "  expected: ${EXPECTED}" >&2
        echo "  actual:   ${ACTUAL}" >&2
        exit 1
    fi
    info "Checksum OK (${ACTUAL})"

    mkdir -p "${WORK}/extract"
    tar -xzf "${WORK}/${ASSET}" -C "${WORK}/extract"
}

install_files() {
    # install_files <dir> <cli bin> <tui bin>
    local DIR="$1" CLI_BIN="$2" TUI_BIN="$3"

    if [ ! -d "$DIR" ]; then
        # sudo only when the plain attempt is refused (system directories).
        if ! mkdir -p "$DIR" 2>/dev/null; then
            command -v sudo >/dev/null 2>&1 \
                || die "cannot create ${DIR} and sudo is not available. Choose another directory with --prefix."
            echo "(sudo will be used to create ${DIR}; it asks for your password)"
            sudo mkdir -p "$DIR" || die "could not create ${DIR}"
        fi
    fi
    # Absolute from here on, so the PATH line and the printed paths do not depend on the cwd.
    DIR="$(cd "$DIR" && pwd)" || die "cannot enter ${DIR}"
    PREFIX="$DIR"

    echo ""
    echo "Installing to ${DIR}:"
    echo "  mdma        (CLI: library control, search, playlists, export)"
    echo "  mdma-tui    (TUI: terminal user interface)"
    echo ""

    if [ -w "$DIR" ]; then
        install -m 755 "$CLI_BIN" "${DIR}/mdma"
        install -m 755 "$TUI_BIN" "${DIR}/mdma-tui"
    else
        command -v sudo >/dev/null 2>&1 \
            || die "${DIR} is not writable and sudo is not available. Re-run as root or choose a writable directory with --prefix, e.g. --prefix \$HOME/.local/bin"
        echo "(sudo will be used because ${DIR} is not user-writable; it asks for your password)"
        echo ""
        sudo install -m 755 "$CLI_BIN" "${DIR}/mdma"
        sudo install -m 755 "$TUI_BIN" "${DIR}/mdma-tui"
    fi
}

main() {
    local OS ARCH ASSET TAG CLI_BIN TUI_BIN BIN

    trap cleanup EXIT
    parse_args "$@"

    OS="${MDMA_INSTALL_TEST_OS:-$(uname -s)}"
    ARCH="${MDMA_INSTALL_TEST_ARCH:-$(uname -m)}"
    ASSET="$(platform_asset "$OS" "$ARCH")"

    if [ -n "${MDMA_INSTALL_TEST_LOCAL_BINS:-}" ]; then
        TAG="${VERSION_ARG:-local}"
        warn "checksum verification skipped: installing local binaries from ${MDMA_INSTALL_TEST_LOCAL_BINS} (test hook)"
        CLI_BIN="${MDMA_INSTALL_TEST_LOCAL_BINS}/mdma"
        TUI_BIN="${MDMA_INSTALL_TEST_LOCAL_BINS}/mdma-tui"
    else
        TAG="$(resolve_tag "$VERSION_ARG")"
        info "Installing ${TAG} (${ASSET})"
        TMPDIR_WORK="$(mktemp -d)"
        download_binaries "$TAG" "$ASSET" "$TMPDIR_WORK"
        CLI_BIN="${TMPDIR_WORK}/extract/mdma"
        TUI_BIN="${TMPDIR_WORK}/extract/mdma-tui"
    fi

    for BIN in "$CLI_BIN" "$TUI_BIN"; do
        [ -f "$BIN" ] || die "expected binary missing from ${ASSET}: $(basename "$BIN")"
        if [ "$OS" = "Darwin" ]; then
            # Files fetched with curl are not quarantined; this is a harmless safety step.
            xattr -d com.apple.quarantine "$BIN" 2>/dev/null || true
        fi
        chmod +x "$BIN"
    done

    install_files "$PREFIX" "$CLI_BIN" "$TUI_BIN"

    # ----------------------------------------------------------------------
    # PATH for a user-local install (zsh is the macOS default shell)
    # ----------------------------------------------------------------------

    local LOGIN_SHELL="${SHELL:-}"
    if [ "$OS" = "Darwin" ] || [ "${LOGIN_SHELL##*/}" = "zsh" ]; then
        local PATH_RC=0
        ensure_path_line "${HOME}" "$PREFIX" "${PATH}" || PATH_RC=$?
        case "$PATH_RC" in
            0) PATH_LINE_ADDED=1 ;;
            3) PATH_LINE_PRESENT=1 ;;
        esac
    fi

    # ----------------------------------------------------------------------
    # Verify installed versions
    # ----------------------------------------------------------------------

    local CLI_VERSION TUI_VERSION
    CLI_VERSION="$("${PREFIX}/mdma" --version 2>/dev/null </dev/null || echo "unknown")"
    # Newer CLIs print "Version: x.y.z"; keep just the version.
    CLI_VERSION="${CLI_VERSION#Version: }"
    TUI_VERSION="$("${PREFIX}/mdma-tui" --version 2>/dev/null </dev/null || echo "${TAG}")"
    TUI_VERSION="${TUI_VERSION#Version: }"

    echo ""
    echo "Installed ${TAG}:"
    echo "  ${PREFIX}/mdma      ${CLI_VERSION}"
    echo "  ${PREFIX}/mdma-tui  ${TUI_VERSION}"
    echo ""

    if [ -n "$NODE" ]; then
        info "Selecting node ${NODE}..."
        if "${PREFIX}/mdma" node select "$NODE" </dev/null; then
            NODE_SELECTED=1
        else
            warn "could not select node ${NODE}. Run '${PREFIX}/mdma node select' later."
        fi
        echo ""
    fi

    print_next_steps "$PREFIX" "$OS" "${SHELL:-}"
}

if [ -z "${MDMA_INSTALL_NO_MAIN:-}" ]; then
    main "$@"
elif [ -z "${BASH_SOURCE[0]:-}" ] || [ "${BASH_SOURCE[0]}" = "$0" ]; then
    # Set by a test hook, yet run as a program: say why nothing happens.
    warn "MDMA_INSTALL_NO_MAIN is set, so nothing was installed. Unset it to install."
fi
