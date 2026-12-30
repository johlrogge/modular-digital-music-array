/// <reference lib="deno.ns" />
// The theme's tokens as app.css gives them, for the tests: the blocks of its three themes (`:root`, the dark default;
// `:root[data-theme="light"]`; `:root[data-theme="dark"]`), and a page's stylesheet in place, which sets the tokens the
// editor reads on an element (the fake page has no stylesheet: getComputedStyle inherits custom properties set there).
/** The three theme blocks of app.css: their names and the custom properties each sets. */
export async function themeBlocks(): Promise<{ readonly theme: string; readonly tokens: ReadonlyMap<string, string> }[]> {
  const css = (await Deno.readTextFile(new URL("../static/app.css", import.meta.url))).replace(/\/\*[^]*?\*\//g, ""); // comments are no declarations
  return ['', '[data-theme="light"]', '[data-theme="dark"]'].map((theme) => {
    const head = ":root" + theme + "{";
    const at = css.indexOf(head);
    if (at < 0) throw new Error("app.css has no " + head);
    const body = css.slice(at + head.length, css.indexOf("}", at));
    const tokens = new Map([...body.matchAll(/(--[a-z0-9-]+)\s*:\s*([^;]+);/g)].map((m) => [m[1]!, m[2]!.trim()] as const));
    return { theme: theme || "default", tokens };
  });
}

/** Set the default theme's `--phrase-*` tokens on `el` (the page's body), as app.css does for every page. */
export async function setPhraseTokens(el: { style: { setProperty(name: string, value: string): void } }): Promise<void> {
  const [dark] = await themeBlocks();
  for (const [name, value] of dark!.tokens) if (name.startsWith("--phrase-")) el.style.setProperty(name, value);
}
