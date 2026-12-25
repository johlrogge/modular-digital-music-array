#!/usr/bin/env bash
# Shared helpers for reading void-packages/srcpkgs/<pkg>/ (the single source of
# truth for package metadata, service files, INSTALL/REMOVE and the rootfs
# overlay). Sourced by create-service-package.sh and scripts/ci/verify-packages.sh.
#
# Sourced only (never executed), so it needs no exec bit.

LIB_REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"

# normalize_words "  a   b " -> "a b" (whitespace-normalise a template list)
normalize_words() {
    local - w out=()
    set -f
    for w in $1; do out+=("$w"); done
    echo "${out[*]-}"
}

# normalize_deps "a b>=1 c" -> "a>=0 b>=1 c>=0"
# xbps-create -D wants a version constraint on every dependency.
normalize_deps() {
    local - dep out=()
    set -f
    for dep in $1; do
        case "$dep" in
            *[\<\>=]*) out+=("$dep") ;;
            *) out+=("${dep}>=0") ;;
        esac
    done
    echo "${out[*]-}"
}

# srcpkg_load DIR
# Sources DIR/template in a subshell (so nothing leaks into the caller) and sets:
#   TPL_PKGNAME TPL_VERSION TPL_REVISION (default 1) TPL_SHORT_DESC
#   TPL_DEPENDS_RAW TPL_DEPENDS (normalised) TPL_CONF_FILES (whitespace-normalised)
#   TPL_TAGS (whitespace-normalised; "mdma-plugin" marks an optional package)
#   TPL_CONFIG_ONLY ("yes" for a package with no binary, e.g. mdma-share; its version is the
#   workspace version in the root Cargo.toml)
#   TPL_NO_SERVICE ("yes" for a package with no runit service, e.g. mdma-node-profile)
srcpkg_load() {
    local dir="$1" tpl out
    tpl="$dir/template"
    if [[ ! -f "$tpl" ]]; then
        echo "Error: $tpl not found" >&2
        return 1
    fi
    out="$(
        # shellcheck disable=SC1090
        . "$tpl" || exit 1
        printf 'TPL_PKGNAME=%q\n' "${pkgname-}"
        printf 'TPL_VERSION=%q\n' "${version-}"
        printf 'TPL_REVISION=%q\n' "${revision-1}"
        printf 'TPL_SHORT_DESC=%q\n' "${short_desc-}"
        printf 'TPL_DEPENDS_RAW=%q\n' "${depends-}"
        printf 'TPL_CONF_FILES=%q\n' "${conf_files-}"
        printf 'TPL_TAGS=%q\n' "${tags-}"
        printf 'TPL_CONFIG_ONLY=%q\n' "${config_only-}"
        printf 'TPL_NO_SERVICE=%q\n' "${no_service-}"
    )" || {
        echo "Error: failed to source $tpl" >&2
        return 1
    }
    eval "$out"
    TPL_DEPENDS="$(normalize_deps "$TPL_DEPENDS_RAW")"
    TPL_CONF_FILES="$(normalize_words "$TPL_CONF_FILES")"
    TPL_TAGS="$(normalize_words "$TPL_TAGS")"
}

# Files in a service dir that runit executes: always 0755.
# service_file_is_exec REL (path relative to the service dir)
service_file_is_exec() {
    case "$1" in
        run|log/run|finish|check|control/*) return 0 ;;
        *) return 1 ;;
    esac
}

# data_file_mode SRC -> 755 if the source file has the user x-bit, else 644
data_file_mode() {
    if [[ -x "$1" ]]; then echo 755; else echo 644; fi
}

# rootfs_file_mode REL SRC -> mode of a rootfs overlay file: 440 for etc/sudoers.d/* (sudo refuses
# a drop-in that is writable or world-readable), else data_file_mode of the source.
rootfs_file_mode() {
    case "$1" in
        etc/sudoers.d/*) echo 440 ;;
        *) data_file_mode "$2" ;;
    esac
}

# cargo_toml_for PKGNAME -> path of the crate manifest that owns the version.
cargo_toml_for() {
    local name="$1" cand
    for cand in "projects/${name}/Cargo.toml" "projects/mdma-${name}/Cargo.toml"; do
        if [[ -f "$LIB_REPO_ROOT/$cand" ]]; then
            echo "$cand"
            return 0
        fi
    done
    return 1
}

# srcpkg_manifest PKGNAME -> manifest that owns the version: the crate's, or for a config-only
# package (call srcpkg_load first) the root Cargo.toml's workspace version.
srcpkg_manifest() {
    if [[ "${TPL_CONFIG_ONLY-}" = yes ]]; then
        echo "Cargo.toml"
    else
        cargo_toml_for "$1"
    fi
}

# workspace_version -> the `version` under [workspace.package] in the root Cargo.toml
workspace_version() {
    awk '/^\[workspace\.package\]/{flag=1; next} /^\[/{flag=0} flag && /^version/{gsub(/[" ]/,""); split($0,a,"="); print a[2]; exit}' "$LIB_REPO_ROOT/Cargo.toml"
}

# cargo_version CARGO_TOML (path relative to the repo root, or absolute)
# Prints the package version, following `version.workspace = true`. The root Cargo.toml (what a
# config-only package uses) gives the workspace version.
cargo_version() {
    local toml="$1" raw
    if [[ "$toml" = Cargo.toml || "$toml" = "$LIB_REPO_ROOT/Cargo.toml" ]]; then
        workspace_version
        return
    fi
    [[ "$toml" = /* ]] || toml="$LIB_REPO_ROOT/$toml"
    [[ -f "$toml" ]] || return 1
    raw="$(grep '^version[. =]' "$toml" | head -1)"
    if echo "$raw" | grep -q 'workspace = true'; then
        workspace_version
    else
        echo "$raw" | sed 's/version *= *"\(.*\)"/\1/'
    fi
}

# console_dir_for PKGNAME -> projects/<pkg>/console (relative to the repo root) when the package
# ships a console extension (ADR-049 section 9). Fails when it has none.
console_dir_for() {
    [[ -d "$LIB_REPO_ROOT/projects/$1/console" ]] || return 1
    echo "projects/$1/console"
}

# console_extension_files DIR -> the files of an extension that a package ships, NUL-separated
# names relative to DIR: extension.json and the top-level *.js. tests/ and anything else stay out.
console_extension_files() {
    (cd "$1" && find . -maxdepth 1 -type f \( -name extension.json -o -name '*.js' \) -printf '%P\0' | sort -z)
}

# install_console_extension SRC_DIR DEST_DIR -> copy the shipped files of an extension into
# DEST_DIR (the package's usr/share/mdma/console/extensions/<pkg>): files 0644, directories 0755.
install_console_extension() {
    local src="$1" dest="$2" rel
    mkdir -p "$dest"
    chmod 755 "$dest"
    while IFS= read -r -d '' rel; do
        install -m 644 "$src/$rel" "$dest/$rel"
    done < <(console_extension_files "$src")
}

# srcpkg_service_dirs DIR -> names of files/<d> directories that are runit
# service directories (everything under files/ except the rootfs overlay).
srcpkg_service_dirs() {
    local d
    for d in "$1"/files/*/; do
        [[ -d "$d" ]] || continue
        d="${d%/}"
        [[ "$(basename "$d")" = rootfs ]] && continue
        basename "$d"
    done
}
