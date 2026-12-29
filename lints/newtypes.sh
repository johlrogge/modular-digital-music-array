#!/usr/bin/env bash
# The newtype ratchet: the findings of lints/newtypes.yml, counted per file and held to
# lints/newtypes.baseline (file<TAB>count), which only shrinks. Runs in the directory it
# is started in.
#   newtypes.sh check               fails on a file above or below its baseline count
#   newtypes.sh baseline            lowers the baseline to the counts; never raises one
#   newtypes.sh baseline --moved    takes rises in some files when the total doesn't rise
#   newtypes.sh baseline --initial  creates the baseline, once
set -euo pipefail

baseline=lints/newtypes.baseline

# The `// newtype: <why>` comments, as real comments and not text in a string literal.
comment_rule='
id: newtype-comment
language: rust
rule:
  kind: line_comment
  regex: ^// newtype:\s*\S
'

# One line per finding, file<TAB>line<TAB>column<TAB>source, without those silenced by
# a `// newtype: <why>` comment that trails their line or stands alone on the one before.
findings() {
    ast-grep scan --inline-rules "$comment_rule" --json=stream . |
        jq -r '[.file, .range.start.line + 1] | @tsv' > "$tmp/comments"
    ast-grep scan --filter '^newtypes$' --json=stream . |
        jq -r 'select(.ruleId == "newtypes")
               | [.file, .range.start.line + 1, .range.start.column + 1, (.lines | split("\n")[0])]
               | @tsv' > "$tmp/raw"
    awk -F'\t' '
        function load(f,   n, x) {
            n = 0
            while ((getline x < f) > 0) src[f, ++n] = x
            close(f)
            loaded[f] = 1
        }
        FILENAME == ARGV[1] { comment[$1, $2] = 1; next }
        {
            if (!($1 in loaded)) load($1)
            if (comment[$1, $2]) next
            if (comment[$1, $2 - 1] && src[$1, $2 - 1] ~ /^[ \t]*\/\/ newtype:/) next
            print
        }' "$tmp/comments" "$tmp/raw" |
        sort -t$'\t' -k1,1 -k2,2n
}

# file<TAB>count per file with findings, sorted by file.
counts() {
    awk -F'\t' '{ n[$1]++ } END { for (f in n) printf "%s\t%d\n", f, n[f] }' | sort -t$'\t' -k1,1
}

# file<TAB>baseline<TAB>current for every file in either, sorted by file.
compare() {
    awk -F'\t' -v OFS='\t' '
        FILENAME == ARGV[1] { b[$1] = $2; next }
        { c[$1] = $2 }
        END {
            for (f in b) print f, b[f], (f in c ? c[f] : 0)
            for (f in c) if (!(f in b)) print f, 0, c[f]
        }' "$baseline" "$1" | sort -t$'\t' -k1,1
}

total() {
    awk -F'\t' '{ n += $2 } END { print n + 0 }' "$1"
}

need_baseline() {
    [ -f "$baseline" ] || { echo "newtypes: no $baseline; create it with: just newtypes-baseline --initial" >&2; exit 1; }
}

tmp=$(mktemp -d)
trap 'rm -rf -- "$tmp"' EXIT

case "${1:-}" in
check)
    need_baseline
    findings > "$tmp/findings"
    counts < "$tmp/findings" > "$tmp/counts"
    compare "$tmp/counts" > "$tmp/compared"
    status=0
    while IFS=$'\t' read -r file allowed now; do
        if [ "$now" -gt "$allowed" ]; then
            echo "newtypes: $file has $now primitives where a newtype belongs; its baseline is $allowed:" >&2
            awk -F'\t' -v f="$file" '$1 == f { printf "  %s:%s:%s: %s\n", $1, $2, $3, $4 }' "$tmp/findings" >&2
            status=1
        elif [ "$now" -lt "$allowed" ]; then
            echo "newtypes: $file is down to $now from $allowed; run \`just newtypes-baseline\` so the baseline stays true" >&2
            status=1
        fi
    done < "$tmp/compared"
    if awk -F'\t' '$3 > $2 { found = 1 } END { exit !found }' "$tmp/compared"; then
        echo "newtypes: give each new one a newtype, or put \`// newtype: <why>\` on its line or alone on the line before (lints/newtypes.yml)" >&2
        echo "newtypes: if code only moved between files, run \`just newtypes-baseline --moved\`" >&2
    fi
    exit "$status"
    ;;
baseline)
    findings | counts > "$tmp/counts"
    case "${2:-}" in
    --initial)
        [ ! -f "$baseline" ] || { echo "newtypes: $baseline exists; --initial only creates it" >&2; exit 1; }
        ;;
    --moved)
        need_baseline
        was=$(total "$baseline")
        now=$(total "$tmp/counts")
        if [ "$now" -gt "$was" ]; then
            echo "newtypes: the total would go from $was to $now; --moved takes moves, not new ones" >&2
            compare "$tmp/counts" | awk -F'\t' '$3 > $2 { printf "  %s: %s to %s\n", $1, $2, $3 }' >&2
            exit 1
        fi
        ;;
    "")
        need_baseline
        if compare "$tmp/counts" |
            awk -F'\t' '$3 > $2 { printf "newtypes: %s would go from %s to %s; the baseline only shrinks\n", $1, $2, $3; found = 1 }
                        END { exit !found }' >&2; then
            echo "newtypes: if code only moved between files, run \`just newtypes-baseline --moved\`" >&2
            exit 1
        fi
        ;;
    *)
        echo "usage: newtypes.sh baseline [--moved | --initial]" >&2
        exit 2
        ;;
    esac
    cp "$tmp/counts" "$baseline"
    echo "newtypes: $baseline holds $(total "$baseline") in $(wc -l < "$baseline") files"
    ;;
*)
    echo "usage: newtypes.sh check | baseline [--moved | --initial]" >&2
    exit 2
    ;;
esac
