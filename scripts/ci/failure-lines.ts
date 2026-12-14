// Pure helper for test-baseline.ts: picks the lines that explain a failed test
// binary out of its output, kept free of I/O so Deno tests can cover it
// (failure-lines_test.ts).
//
// Two output shapes reach it: libtest binaries, and the cucumber (acceptance)
// tests in mdma-bdd (`harness = false`). The cucumber tests run only inside the
// baseline's instrumented pass, so this report is all CI shows of a failed scenario.

// libtest: the FAILED test lines, then the `failures:` part (each
// `---- name stdout ----` block with its panic message, and the list of names).
// cucumber: each failed step under its feature and scenario, with its diagnostics.
export function failureLines(section: string[]): string[] {
  const failed = section.filter((l) => /^test .* \.\.\. FAILED$/.test(l));
  const from = section.findIndex((l) => l === "failures:");
  const to = section.findIndex((l) => l.startsWith("test result:"));
  const details = from >= 0 ? section.slice(from, to >= 0 ? to : undefined) : [];
  return [...failed, ...details, ...cucumberFailures(section)];
}

const indentOf = (l: string) => l.length - l.trimStart().length;

// A failed step is a `✘` line; its diagnostics follow, indented deeper. The next
// step, scenario or feature is indented the same or less, which ends the block.
function cucumberFailures(section: string[]): string[] {
  const out: string[] = [];
  let feature: string | null = null;
  let scenario: string | null = null;
  for (let i = 0; i < section.length; i++) {
    const line = section[i];
    if (/^Feature:/.test(line)) {
      feature = line;
      scenario = null;
      continue;
    }
    if (/^\s+(Scenario|Scenario Outline|Example|Background|Rule)\b.*:/.test(line)) {
      scenario = line;
      continue;
    }
    if (!/^\s*✘/.test(line)) continue;
    if (feature !== null) out.push(feature);
    if (scenario !== null) out.push(scenario);
    feature = scenario = null; // print each header once
    out.push(line);
    const indent = indentOf(line);
    while (
      i + 1 < section.length && section[i + 1].trim() !== "" && indentOf(section[i + 1]) > indent
    ) {
      out.push(section[++i]);
    }
  }
  return out;
}
