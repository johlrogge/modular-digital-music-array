#!/usr/bin/env bash
# Guard for every `just deploy-*` recipe: a deploy never goes to production by
# default. Usage: check-host.sh <recipe> <host> [flags...]
#
#   - a host is required (positional argument or PI_HOST)
#   - a host starting with '-' is a mistake, not a hostname
#   - production needs an explicit --production flag after the host
#   - --production for a non-production host is rejected
#
# Optional env: DEPLOY_SSH_CONFIG, the ssh config the deploy recipes use. If the
# file exists, ssh aliases are resolved offline with `ssh -G` (no connection).
set -euo pipefail
# No globbing: flags are split into words below and must not expand (e.g. '*').
set -f

# Production names, normalised (lowercase, no trailing '.', no '.local').
# Defined once, here.
PRODUCTION_NAMES=(mdma-johlyroger pi)
# Only a hint for the error texts.
STAGE_HOST="mdma-stage2.local"

normalise() {
    local n="${1,,}"
    n="${n%.}"
    n="${n%.local}"
    printf '%s' "$n"
}

is_production_name() {
    local n
    n="$(normalise "$1")"
    local p
    for p in "${PRODUCTION_NAMES[@]}"; do
        [ "$n" = "$p" ] && return 0
    done
    return 1
}

# True if the host, or what ssh resolves it to, is production.
is_production() {
    is_production_name "$1" && return 0
    local ssh_args=(-G)
    if [ -n "${DEPLOY_SSH_CONFIG:-}" ] && [ -f "$DEPLOY_SSH_CONFIG" ]; then
        ssh_args+=(-F "$DEPLOY_SSH_CONFIG")
    fi
    local resolved
    resolved="$(ssh "${ssh_args[@]}" -- "$1" 2>/dev/null | awk '$1 == "hostname" { print $2; exit }')" || resolved=""
    if [ -n "$resolved" ] && is_production_name "$resolved"; then
        return 0
    fi
    return 1
}

recipe="${1:?recipe name required}"
host="${2:-}"
shift 2 || true

production_flag=false
for arg in "$@"; do
    # a flags argument may carry several space-joined words (or be empty)
    for flag in $arg; do
        case "$flag" in
            --production) production_flag=true ;;
            *)
                echo "error: unknown flag '$flag'. The only flag is --production." >&2
                exit 1
                ;;
        esac
    done
done

if [ -z "$host" ]; then
    echo "error: no host given. Use: just $recipe <host>   or   PI_HOST=<host> just $recipe   (stage2 is $STAGE_HOST)" >&2
    exit 1
fi

if [ "$host" = "--production" ]; then
    echo "error: '--production' must come after the host. PI_HOST can't carry production: run just $recipe <host> --production" >&2
    exit 1
fi

if [[ "$host" == -* ]] || ! [[ "$host" =~ ^[A-Za-z0-9.-]+$ ]]; then
    echo "error: '$host' is not a host name (only letters, digits, '.' and '-', not starting with '-'). Use: just $recipe <host> [--production]   (stage2 is $STAGE_HOST)" >&2
    exit 1
fi

if is_production "$host"; then
    if ! $production_flag; then
        echo "error: $host is production. If you mean it, run: just $recipe $host --production" >&2
        exit 1
    fi
elif $production_flag; then
    echo "error: --production given, but $host is not production (${PRODUCTION_NAMES[*]}). Drop the flag." >&2
    exit 1
fi
