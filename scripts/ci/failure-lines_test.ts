import { failureLines } from "./failure-lines.ts";

// No external assert dependency: the CI shell may be offline.
function assertEquals(actual: unknown, expected: unknown) {
  const a = JSON.stringify(actual);
  const e = JSON.stringify(expected);
  if (a !== e) throw new Error(`expected ${e}, got ${a}`);
}

Deno.test("libtest: FAILED lines, then the failures part up to the result line", () => {
  const section = [
    "running 2 tests",
    "test a::ok ... ok",
    "test a::bad ... FAILED",
    "",
    "failures:",
    "",
    "---- a::bad stdout ----",
    "assertion failed",
    "",
    "failures:",
    "    a::bad",
    "",
    "test result: FAILED. 1 passed; 1 failed; 0 ignored",
  ];
  assertEquals(failureLines(section), ["test a::bad ... FAILED", ...section.slice(4, 12)]);
});

// Captured from a real run of the cucumber (acceptance) tests with one failing step.
const CUCUMBER = [
  "Feature: Parse date expression",
  "  Scenario Outline: Year expressions",
  "   ✔  Given today's date is \"2024-01-01\"",
  "   ✔  Then the result should be \"2024-02-01\"",
  "Feature: Probe failure output",
  "  Scenario: Deliberately wrong date",
  "   ✔  Given today's date is \"2024-01-01\"",
  "   ✔  And the date expression is \"~/2/1\"",
  "   ✔  When I parse the date expression",
  "   ✘  Then the result should be \"1999-12-31\"",
  "      Step failed:",
  "      Defined: features/zz_probe/probe.feature:7:5",
  "      Matched: projects/bdd/src/steps/date_expression_steps.rs:29:1",
  "      Step panicked. Captured output: assertion `left == right` failed: date expression mismatch",
  "        left: \"2024-02-01\"",
  "       right: \"1999-12-31\"",
  "[Summary]",
  "7 features",
  "59 scenarios (58 passed, 1 failed)",
  "264 steps (263 passed, 1 failed)",
];

Deno.test("cucumber: the failed step with its feature, scenario and diagnostics", () => {
  assertEquals(failureLines(CUCUMBER), CUCUMBER.slice(4, 6).concat(CUCUMBER.slice(9, 16)));
});

Deno.test("cucumber: a second failure in the same scenario repeats no headers", () => {
  const section = [
    "Feature: F",
    "  Scenario: S",
    "   ✘  Given a",
    "      Step failed:",
    "   ✘  Then b",
    "      Step failed:",
    "  Scenario: T",
    "   ✘  Then c",
    "[Summary]",
  ];
  assertEquals(failureLines(section), [
    "Feature: F",
    "  Scenario: S",
    "   ✘  Given a",
    "      Step failed:",
    "   ✘  Then b",
    "      Step failed:",
    "  Scenario: T",
    "   ✘  Then c",
  ]);
});

Deno.test("passing output gives no lines", () => {
  assertEquals(failureLines(CUCUMBER.slice(0, 4)), []);
  assertEquals(failureLines(["test a::ok ... ok", "test result: ok. 1 passed; 0 failed"]), []);
});
