# Test baseline

`test-baseline.json` records, per crate, the number of passing tests and the
line coverage at a known commit, plus the number of console JS tests.

## The rule

- There is a baseline, and nothing may regress from it.
- A crate's test count and line coverage may only go up.
- Tests improve gradually and are written test-first. When a slice raises a
  number, ratchet the baseline upward in the same change.
- New crates must be added to the baseline (a missing entry fails the check).
- Coverage tolerates `COVERAGE_TOLERANCE_PCT` (0.1 points, a named constant in
  `scripts/ci/test-baseline.ts`) to absorb rounding noise.

`line_coverage_pct: null` means coverage has not been measured for that crate
yet. The check then compares test counts only. The first update run on a machine
with `cargo-llvm-cov` fills the numbers in.

## Commands

```
just test-baseline-check                                  # fail on any regression
just test-baseline-update                                 # ratchet upward, refuse decreases
just test-baseline-update --allow-decrease "<reason>"     # deliberate decrease, reason is logged
```

Both re-measure through the polylith dev profile: the whole test suite runs
once, instrumented by `cargo-llvm-cov` (show-env flow, separate target dir
`target/llvm-cov-target`), which yields both the test counts and the coverage.
The laptop-only GUI crates `dj-workspace` and `bevy-app` are in the dev
profile but excluded (`EXCLUDED_CRATES` in the script), since CI cannot build
them. Without `cargo-llvm-cov` the script fails when `CI` is set and only
warns locally.

Test counts include unit, integration and doc tests that report a `test result`
line. Cucumber (`harness = false`) scenarios are not counted. Coverage needs
`cargo-llvm-cov` and the `llvm-tools-preview` rustup component in the devenv shell.
