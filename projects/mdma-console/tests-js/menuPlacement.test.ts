/// <reference lib="deno.ns" />
// Deno.test's types; deno.json leaves deno.ns out so browser code can't use Deno
// A tripwire against deleting or changing the CSS that places the action menu (#272): no script
// measures it, so these rules in app.css are all that places it. It checks the text of the rules,
// not where a browser puts the menu (no layout runs here); that was checked on stage2.
import { assertEquals } from "./fakeNode.ts";

const css = Deno.readTextFileSync(new URL("../static/app.css", import.meta.url));

/** The declarations of every rule for exactly `selector`, outside any @media and inside the phone one. */
function rules(selector: string): { wide: Record<string, string>; phone: Record<string, string> } {
  const phoneAt = css.indexOf("@media (max-width:599px){\n  .menu{");
  const declarations = (text: string) =>
    Object.fromEntries(
      [...text.matchAll(new RegExp("(?:^|\\n)\\s*" + selector.replace(".", "\\.") + "\\{([^}]*)\\}", "g"))]
        .flatMap((m) => m[1]!.split(";"))
        .filter(Boolean)
        .map((d) => [d.slice(0, d.indexOf(":")), d.slice(d.indexOf(":") + 1)]),
    );
  const phoneEnd = css.indexOf("\n}", phoneAt);
  return { wide: declarations(css.slice(0, phoneAt)), phone: declarations(css.slice(phoneAt, phoneEnd)) };
}

Deno.test("menu placement: the opener is the anchor while its menu is open", () => {
  assertEquals(rules(".opening").wide["anchor-name"], "--menu");
  assertEquals(rules(".menu").wide["position-anchor"], "--menu");
});

Deno.test("menu placement: below or above its opener, whichever has more room, and never over it", () => {
  const { wide } = rules(".menu");
  assertEquals(wide["position-area"], "block-end span-inline-start");
  assertEquals(wide["position-try-fallbacks"], "flip-block,flip-inline,flip-block flip-inline");
  assertEquals(wide["position-try-order"], "most-block-size");
  // The area is its containing block: a menu taller than the room scrolls inside it.
  assertEquals([wide["max-height"], wide["overflow"]], ["min(70dvh,calc(100% - 8px))", "auto"]);
});

Deno.test("menu placement: under 600 px a bottom sheet, not anchored", () => {
  const { phone } = rules(".menu");
  assertEquals([phone["position-area"], phone["position-try-fallbacks"], phone["position-try-order"]], ["none", "none", "normal"]);
  assertEquals([phone["top"], phone["bottom"], phone["left"], phone["right"], phone["max-height"]], ["auto", "0", "0", "0", "70dvh"]);
});
