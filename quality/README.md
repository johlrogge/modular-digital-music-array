# Test baseline

`test-baseline.json` records, per crate, the number of passing tests and the
line coverage at a known commit, plus the number of console JS tests.

## The rule

- There is a baseline, and nothing may regress from it.
- A crate's line coverage may only go up. Test counts are information only:
  a lower count never fails the check (it is printed as `info:`), because
  deliberate test consolidation lowers counts and coverage already catches a
  removed test that covered something.
- Tests improve gradually and are written test-first. When a slice raises
  coverage, ratchet the baseline upward in the same change.
- New crates must be added to the baseline (a missing entry fails the check).
- Coverage tolerates `COVERAGE_TOLERANCE_PCT` (0.1 points, a named constant in
  `scripts/ci/baseline-merge.ts`) to absorb rounding noise.

`commit` is the HEAD the test counts were measured at. `coverage_commit` is the
commit CI measured the coverage at (set by `update --coverage-from`, carried over
otherwise; optional, and also recorded in `allowed_decreases` entries).

`line_coverage_pct: null` means coverage has not been measured for that crate
yet. The check then has nothing to compare for that crate. It stays null until an
`update --coverage-from` with CI's file covers the crate.

## Commands

```
just test-baseline-check                                  # fail on coverage regressions (in CI) and missing crates; counts are info; writes target/test-baseline-measured.json
just test-baseline-update                                 # record test counts as measured (up or down), leave coverage alone
just test-baseline-update --coverage-from <file>          # also take coverage from CI's measured file
just test-baseline-update --coverage-from <file> --allow-local-coverage  # accept a file not measured in CI (needs --coverage-from)
just test-baseline-update --allow-decrease "<reason>"     # deliberate coverage decrease or removed crate, reason is logged
```

Outside CI, `test-baseline-check` only warns about coverage below the baseline
(including cargo-llvm-cov being unavailable); it fails on crates gone or new
crates missing from the baseline. In CI (`CI` set) coverage findings fail as well.
Lower test or console JS counts are only printed.

## Temp-file leak check (#209)

`check` runs the test suite (cargo and the console JS tests) with `TMPDIR` set to a
fresh short directory under `/tmp` (`/tmp/mdma-tl.XXXXXX`; short because unix
socket paths are limited to about 107 bytes). If anything is left in it afterwards,
the check fails, locally and in CI, listing the first 50 entries. Tests must clean
up what they create, also on panic: use `tempfile::TempDir`. The directory is
always removed afterwards. Paths hard-coded under `/tmp` are not caught; there
should be none. `just test-tmp-leaks` runs only this check (uninstrumented tests,
same code in `scripts/ci/test-baseline.ts` and `scripts/ci/tmp-leaks.ts`).

Tests that keep ipc sockets on disk take their directory from
`nng_transport::test_support::socket_dir` (ADR-056), which puts it under
`$TMPDIR/mdma-ts-<uid>/<pid>-<tag>-<random>/`, so inside the private
`TMPDIR` the leak check watches. Before the run starts, `scripts/ci/socket-sweep.ts`
removes dirs of dead pids from the real `$TMPDIR` (those a killed run left), never
those of a live run; `just test-sockets-sweep` does the same by hand.

Coverage baselines come only from CI, never from a local run: coverage depends
on timing and environment, so a laptop value can be higher than CI's and turn
CI red. To raise them, download the `test-baseline-measured` artifact from the
CI run on develop (`gh run download <id> -n test-baseline-measured -D target/ci-baseline/`; a
separate directory, so a local check cannot overwrite it), then
`just test-baseline-update --coverage-from target/ci-baseline/test-baseline-measured.json`.
The file records `ci`, `tests_failed`, `coverage_available` and its `commit`;
update refuses a file that was not measured in CI (`--allow-local-coverage`
overrides only that), had failing tests, lacked coverage, or whose commit is not
an ancestor of HEAD (a different commit only warns).
Coverage is taken as-is from that file, not max(old, new), so CI's own timing
noise does not ratchet upward. The drift: each deliberate update may lower
coverage by up to 0.1 without `--allow-decrease`, so review the diff. A crate
missing from the file keeps its old coverage; a new crate gets `null` until a
file covers it.

`check` re-measures through the polylith dev profile: the whole test suite runs
once, instrumented by `cargo-llvm-cov` (show-env flow, separate target dir
`target/llvm-cov-target`), which yields both the test counts and the coverage.
`update` only runs the tests, uninstrumented, for the counts.
Each measurement starts from an empty coverage build dir (deleted first; slower, but deterministic, and it fails if stale `.profraw` remain).
CI does not cache `target/llvm-cov-target`, so stale coverage artifacts are never restored.
The laptop-only GUI crates `dj-workspace` and `bevy-app` are in the dev
profile but excluded (`EXCLUDED_CRATES` in the script), since CI cannot build
them. Without `cargo-llvm-cov` the script fails when `CI` is set and only
warns locally.

Test counts include unit, integration and doc tests that report a `test result`
line. Cucumber (`harness = false`) scenarios are not counted. Coverage needs
`cargo-llvm-cov` and the `llvm-tools-preview` rustup component in the devenv shell.
