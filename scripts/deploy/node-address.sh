#!/usr/bin/env bash
# The address ssh connects to for a node: the `hostname` of `ssh -G <node>`, resolved offline from
# ~/.ssh/config (no connection). Usage: node-address.sh <node>. Prints the address, or fails saying why.
#
# The one place a node's address is resolved: check-host.sh (the production guard) and
# `just console-measure-upnext` (which hands the address to the harness) both use this.
set -euo pipefail

node="${1:?node name required}"
out="$(ssh -G -- "$node")"
address="$(awk '$1 == "hostname" { print $2; exit }' <<<"$out")"
if [ -z "$address" ]; then
    echo "error: ssh -G gives no hostname for $node" >&2
    exit 1
fi
printf '%s\n' "$address"
