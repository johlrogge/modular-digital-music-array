// An element as the parity tests compare it with a frozen DOM build (fixtures/dom_rows.json,
// fixtures/dom_cards.json): tag, attributes but the inline style (classes as a set), custom properties,
// own text, children. And where two lists of shapes differ, as lines a failing test prints.
import { FakeElement, FakeText } from "./ui/dom.ts";

export interface Shape {
  tag: string;
  attrs: Record<string, string>;
  props: Record<string, string>;
  text: string;
  kids: Shape[];
}

export function shape(e: FakeElement): Shape {
  const attrs: Record<string, string> = {};
  for (const [k, v] of [...e.attributes].sort(([a], [b]) => a.localeCompare(b))) {
    if (k === "style") continue;
    attrs[k] = k === "class" ? v.split(" ").filter(Boolean).sort().join(" ") : v;
  }
  const props = Object.fromEntries([...e.style.properties].sort(([a], [b]) => a.localeCompare(b)));
  const text = e.children.filter((n): n is FakeText => n instanceof FakeText).map((t) => t.data).join("");
  const kids = e.children.filter((n): n is FakeElement => n instanceof FakeElement).map(shape);
  return { tag: e.tag, attrs, props, text, kids };
}

/** Where two lists of shapes differ, as "path: utsikt | dom" lines; none when they are the same. */
export function differences(view: (Shape | null)[], dom: (Shape | null)[], at = ""): string[] {
  const out: string[] = [];
  for (let i = 0; i < Math.max(view.length, dom.length); i++) {
    const [a, b] = [view[i], dom[i]];
    const here = at + "/" + (a?.tag ?? b?.tag) + "[" + i + "]";
    if (!a || !b || a.tag !== b.tag) {
      out.push(here + ": " + (a ? a.tag : "none") + " | " + (b ? b.tag : "none"));
      continue;
    }
    for (const k of new Set([...Object.keys(a.attrs), ...Object.keys(b.attrs)])) {
      if (a.attrs[k] !== b.attrs[k]) out.push(here + " " + k + ": " + a.attrs[k] + " | " + b.attrs[k]);
    }
    if (JSON.stringify(a.props) !== JSON.stringify(b.props)) out.push(here + " style: " + JSON.stringify(a.props) + " | " + JSON.stringify(b.props));
    if (a.text !== b.text) out.push(here + " text: " + a.text + " | " + b.text);
    out.push(...differences(a.kids, b.kids, here));
  }
  return out;
}
