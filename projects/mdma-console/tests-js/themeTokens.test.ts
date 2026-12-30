/// <reference lib="deno.ns" />
// Deno.test's types; deno.json leaves deno.ns out so browser code can't use Deno
// The phrase tints are theme tokens (#305): every phrase type has its --phrase-<type> in each of app.css's three theme
// blocks, and so does the colour of a phrase's name, which the zoomed view and the overview both use.
import { assertEquals } from "./fakeNode.ts";
import { themeBlocks } from "./themeTokens.ts";

const { PHRASE_KINDS } = await import("../static/js/editorLogic.js");

Deno.test("every phrase type, and a phrase's name, has its token in each of the three theme blocks", async () => {
  const wanted = [...PHRASE_KINDS.map((k: { kind: string }) => "--phrase-" + k.kind), "--phrase-name"];
  for (const { theme, tokens } of await themeBlocks()) {
    assertEquals([theme, wanted.filter((name) => !tokens.get(name))], [theme, []]);
  }
});
