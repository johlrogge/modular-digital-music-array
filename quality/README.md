# Test baseline

`test-baseline.json` records, per crate, the number of passing tests and the
best line coverage CI has measured (its high-water mark), plus the number of
console JS tests.

## The rule

- There is a baseline, and nothing may regress from it.
- A crate's coverage mark only goes up: `line_coverage_pct` is the highest
  coverage CI ever measured for the crate. Whenever a measurement beats it,
  `test-baseline-update --coverage-from` replaces it; no command lowers it.
- `check` compares each crate with its mark:
  - more than `COVERAGE_SLACK_PCT` (0.3 points, a named constant in
    `scripts/ci/baseline-merge.ts`) below: fails;
  - below, within 0.3: passes with a warning naming the crate, its coverage,
    its mark and the gap (`mdma-usb 94.10% is 0.20 below its best 94.30%; fix
    it in the next change`). Fix it in the next change; it is not an allowance
    to spend;
  - at the mark: passes; above it: passes and says it can be recorded.

  Under GitHub Actions (`GITHUB_ACTIONS=true`) these lines are annotations
  (`::warning title=coverage::…`, `::error` for a failure, `::notice` for a
  gain), so they show on the run's summary page; elsewhere they are plain
  `warning:` / `notice:` lines. A summary line closes the output.
- Coverage is deterministic. The slack is for a small slip to be fixed in the
  next change, not for noise: a crate whose coverage differs between runs of
  the same commit is a bug to fix (as mdma-usb's was in 0.65.0), never a reason
  to widen the slack.
- Test counts are information only:
  a lower count never fails the check (it is printed as `info:`), because
  deliberate test consolidation lowers counts and coverage already catches a
  removed test that covered something.
- Tests improve gradually and are written test-first. When a slice raises
  coverage, ratchet the baseline upward in the same change.
- New crates must be added to the baseline (a missing entry fails the check).

`commit` is the HEAD the test counts were measured at. `coverage_commit` is the
commit CI measured the coverage at (set by `update --coverage-from`, carried over
otherwise; optional, and also recorded in `allowed_decreases` entries).

`line_coverage_pct: null` means coverage has not been measured for that crate
yet. The check then has nothing to compare for that crate. It stays null until an
`update --coverage-from` with CI's file covers the crate.

## Commands

```
just test-baseline-check                                  # fail on coverage >0.3 below its best (in CI) and missing crates, warn within 0.3; counts are info; writes target/test-baseline-measured.json
just test-baseline-update                                 # record test counts as measured (up or down), leave coverage alone
just test-baseline-update --coverage-from <file>          # also raise coverage marks that CI's measured file beats (never lowers them)
just test-baseline-update --coverage-from <file> --allow-local-coverage  # accept a file not measured in CI (needs --coverage-from)
just test-baseline-update --allow-decrease "<reason>"     # removed crate, reason is logged (coverage marks are never lowered)
```

Outside CI, `test-baseline-check` only warns about coverage more than 0.3 below
the mark (including cargo-llvm-cov being unavailable); it fails on crates gone or
new crates missing from the baseline. In CI (`CI` set) those coverage findings
fail as well. Coverage within 0.3 below the mark warns in both.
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

Coverage marks come only from CI, never from a local run: coverage depends
on timing and environment, so a laptop value can be higher than CI's and turn
CI red. To raise them, download the `test-baseline-measured` artifact from the
CI run on develop (`gh run download <id> -n test-baseline-measured -D target/ci-baseline/`; a
separate directory, so a local check cannot overwrite it), then
`just test-baseline-update --coverage-from target/ci-baseline/test-baseline-measured.json`.
The file records `ci`, `tests_failed`, `coverage_available` and its `commit`;
update refuses a file that was not measured in CI (`--allow-local-coverage`
overrides only that), had failing tests, lacked coverage, or whose commit is not
an ancestor of HEAD (a different commit only warns).
Each crate's new mark is max(old mark, measured): a crate measured above its
mark is raised (printed as `raised:`), one measured below keeps its mark
(printed as `kept best:`). Since coverage is deterministic, a raised mark is
real. A crate missing from the file keeps its mark; a new crate gets `null`
until a file covers it.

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
