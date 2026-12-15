// The review draws its toggles as chips and states "selected" with aria-checked (radios, checkboxes) or
// aria-pressed (plain toggles). The console stylesheet must have a selected rule for each, or a selected
// toggle looks like an unselected one. Reads app.css (console-js-test allows reading the console's static dir).
import { same } from "./pageKit.js";

const css = await Deno.readTextFile(new URL("../../../mdma-console/static/app.css", import.meta.url));

/** The selectors of every rule in the stylesheet, one by one. */
const selectors = css
  .split("}")
  .map((rule) => rule.split("{")[0])
  .flatMap((list) => list.split(",").map((s) => s.trim()));

for (const attr of ["aria-pressed", "aria-checked"]) {
  Deno.test(`a selected chip is styled for ${attr}`, () => {
    const want = `.chip[${attr}="true"]`;
    same(selectors.includes(want), true);
  });
}
