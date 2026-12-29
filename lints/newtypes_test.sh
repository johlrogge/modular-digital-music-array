#!/usr/bin/env bash
# Tests for the newtype ratchet (lints/newtypes.sh), on a fixture crate in a temporary
# directory with this repo's rule and script. Prints each step's output.
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
dir=$(mktemp -d)
trap 'rm -rf -- "$dir"' EXIT
mkdir -p "$dir/lints" "$dir/src"
cp "$here/../sgconfig.yml" "$dir/"
cp "$here/newtypes.yml" "$here/newtypes.sh" "$dir/lints/"
cd "$dir"

failures=0
# step <name> <pass|fail> <text the output must hold> <command...>
step() {
    local name=$1 want=$2 text=$3 got out
    shift 3
    if out=$("$@" 2>&1); then got=pass; else got=fail; fi
    printf -- '--- %s: %s\n%s\n' "$name" "$got" "$out"
    if [ "$got" != "$want" ] || ! grep -qF -- "$text" <<< "$out"; then
        echo "FAILED: $name: wanted $want with \"$text\"" >&2
        failures=$((failures + 1))
    fi
}

lib() { printf '%s\n' "$@" > src/lib.rs; }

lib 'pub struct Name(String);' 'pub fn old(n: u32) {}'
step "initial baseline" pass "holds 1 in 1 files" lints/newtypes.sh baseline --initial
step "initial only once" fail "--initial only creates it" lints/newtypes.sh baseline --initial
step "clean against baseline" pass "" lints/newtypes.sh check

lib 'pub struct Name(String);' 'pub fn old(n: u32) {}' 'pub fn greet(name: String) -> bool { true }'
step "new primitive fails" fail "src/lib.rs:3:20: pub fn greet" lints/newtypes.sh check
step "baseline refuses to rise" fail "src/lib.rs would go from 1 to 3" lints/newtypes.sh baseline

lib 'pub struct Name(String);' 'pub struct Greeted(bool);' 'pub fn old(n: u32) {}' 'pub fn greet(name: Name) -> Greeted { Greeted(true) }'
step "newtype passes" pass "" lints/newtypes.sh check

lib 'pub struct Name(String);' 'pub fn old(n: u32) {}' '// newtype: the C API takes a string' 'pub fn greet(name: String) {}'
step "comment before passes" pass "" lints/newtypes.sh check

lib 'pub struct Name(String);' 'pub fn old(n: u32) {}' 'pub fn greet(name: String) {} // newtype: the C API takes a string'
step "comment on the line passes" pass "" lints/newtypes.sh check

lib 'pub struct Name(String);' 'pub fn old(n: u32) {}' '// newtype:' 'pub fn greet(name: String) {}'
step "comment without why fails" fail "src/lib.rs:4:20" lints/newtypes.sh check

lib 'pub struct Name(String);' 'pub fn old(n: u32) {}' 'pub struct Pair { a: Option<&'"'"'static str>, b: Vec<u8> }' 'pub enum E { V(char) }'
step "fields, Option and variants count; Vec does not" fail "has 3 primitives" lints/newtypes.sh check

lib 'pub struct Name(String);' 'pub fn old(n: u32) {}' 'pub fn r() -> Result<String, E> { todo!() }'
step "a primitive in a Result counts" fail "src/lib.rs:3:15: pub fn r() -> Result<String, E>" lints/newtypes.sh check

lib 'pub struct Name(String);' 'pub fn old(n: u32) {}' 'pub struct At { at: (u32, u32) }'
step "a tuple of primitives counts" fail "src/lib.rs:3:21: pub struct At" lints/newtypes.sh check

lib 'pub struct Name(String);' 'pub fn old(n: u32) {}' 'pub fn key(k: [u8; 32]) {}'
step "an array of primitives counts" fail "src/lib.rs:3:15: pub fn key" lints/newtypes.sh check

lib 'pub struct Name(String);' 'pub fn old(n: u32) {}' 'pub fn named(n: impl Into<std::string::String>) {}'
step "impl Into and a full path count" fail "src/lib.rs:3:17: pub fn named" lints/newtypes.sh check

lib 'pub struct Name(String);' 'pub fn old(n: u32) {}' 'pub fn raw(b: &[u8], v: Vec<u8>, f: impl Fn(&str) -> bool) {}'
step "slices, Vecs and callbacks do not count" pass "" lints/newtypes.sh check

lib 'pub struct Name(String);' 'pub fn old(n: u32) {}' 'pub fn greet(name: String) { let _ = "// newtype: in a string"; }'
step "a comment in a string literal does not silence" fail "src/lib.rs:3:20" lints/newtypes.sh check

lib 'pub struct Name(String);' 'pub fn old(n: u32) {}' 'const NOTE: &str = "// newtype: in a string";' 'pub fn greet(name: String) {}'
step "nor does one on the line before" fail "src/lib.rs:4:20" lints/newtypes.sh check

lib 'pub struct Name(String);' 'pub fn old(n: u32) {}' '#[cfg(all(test, feature = "x"))]' 'pub fn t(a: u8) {}'
step "cfg(all(test, ...)) is test code" pass "" lints/newtypes.sh check

lib 'pub struct Name(String);' 'pub fn old(n: u32) {}' '#[cfg(not(test))]' 'pub fn t(a: u8) {}'
step "cfg(not(test)) is not" fail "src/lib.rs:4:13" lints/newtypes.sh check

lib 'pub struct Name(String);' 'pub fn old(n: u32) {}' 'impl From<String> for Name { fn from(s: String) -> Self { Name(s) } }' '#[cfg(test)]' 'mod tests { fn t(a: u8) -> bool { true } }'
printf '%s\n' 'pub fn helper(a: u8) {}' > src/lib_tests.rs
step "trait impls and test code are skipped" pass "" lints/newtypes.sh check

lib 'pub struct Name(String);' 'pub struct Count(u32);' 'pub fn old(n: Count) {}'
step "stale-high baseline fails" fail "src/lib.rs is down to 0 from 1; run \`just newtypes-baseline\`" lints/newtypes.sh check
step "baseline shrinks" pass "holds 0 in 0 files" lints/newtypes.sh baseline
step "clean after shrinking" pass "" lints/newtypes.sh check

printf '%s\n' 'pub fn more(a: i64) {}' > 'src/more here.rs'
step "new file fails" fail "src/more here.rs has 1 primitives" lints/newtypes.sh check
step "baseline refuses a new file" fail "src/more here.rs would go from 0 to 1" lints/newtypes.sh baseline
step "--moved refuses a rise in the total" fail "the total would go from 0 to 1" lints/newtypes.sh baseline --moved
rm 'src/more here.rs'

lib 'pub struct Name(String);' 'pub fn kept(n: u32) {}' 'pub fn going(n: u32) {}'
rm lints/newtypes.baseline
step "a new start" pass "holds 2 in 1 files" lints/newtypes.sh baseline --initial
lib 'pub struct Name(String);' 'pub fn kept(n: u32) {}'
printf '%s\n' 'pub fn going(n: u32) {}' > 'src/b c.rs'
step "a moved fn fails the check" fail "src/b c.rs has 1 primitives" lints/newtypes.sh check
step "the strict baseline refuses the move" fail "newtypes-baseline --moved" lints/newtypes.sh baseline
step "--moved takes the move" pass "holds 2 in 2 files" lints/newtypes.sh baseline --moved
step "clean after the move" pass "" lints/newtypes.sh check
printf '%s\n' 'pub fn going(n: u32) {}' 'pub fn added(n: u32) {}' > 'src/b c.rs'
step "--moved refuses a move that adds one" fail "the total would go from 2 to 3" lints/newtypes.sh baseline --moved

if [ "$failures" -ne 0 ]; then
    echo "newtypes_test: $failures failed" >&2
    exit 1
fi
echo "newtypes_test: all passed"
