// utsikt's in-memory DOM (ui/dom.ts) grown to what the console's pages need: the track lists, the menus,
// the toast. Selectors are the simple ones the console uses: tags, #id, .class,
// [attr], [attr="value"] and :focus-within, joined by spaces or `>` or listed with commas. Nothing is laid out
// (every box is 0 by 0 unless a test sets its `rect`), frames and timers run only when the test says, and the page watchers
// (MutationObserver) are told by `mutated()`, as a browser would after a change. Installed with
// `{ mutations: "recorded" }`, a MutationObserver is told of the changes under the node it observes
// instead, as a browser does (in a microtask after the change): a child added or removed, an
// attribute set or removed, a text's data. A style property set is not one (it is no attribute here).
import { FakeDocument, FakeElement, type FakeObserver, FakeStyle, FakeText } from "./ui/dom.ts";

/** utsikt's custom properties, plus the plain ones (`opacity`, `transform`) the DOM-world rows write. */
class PageStyle extends FakeStyle {
  [prop: string]: unknown;
}

type Compound = { tag: string | null; id: string | null; classes: string[]; attrs: [string, string | null][]; focusWithin: boolean };

function compound(text: string): Compound {
  const c: Compound = { tag: null, id: null, classes: [], attrs: [], focusWithin: false };
  const re = /^([a-z][a-z0-9-]*)|#([\w-]+)|\.([\w-]+)|\[([\w-]+)(?:="([^"]*)")?\]|(:focus-within)/gy;
  re.lastIndex = 0;
  for (let m = re.exec(text); m && m[0]; m = re.exec(text)) {
    if (m[1]) c.tag = m[1];
    else if (m[2]) c.id = m[2];
    else if (m[3]) c.classes.push(m[3]);
    else if (m[4]) c.attrs.push([m[4], m[5] ?? null]);
    else c.focusWithin = true;
    if (re.lastIndex === text.length) return c;
  }
  throw new Error("fakeBrowser: a selector it doesn't know: " + text);
}

/** A compound and how it joins the one before it: a descendant (a space) or a child (`>`). */
type Step = Compound & { child: boolean };

function chainOf(text: string): Step[] {
  const steps: Step[] = [];
  let child = false;
  for (const token of text.trim().split(/\s*(>)\s*|\s+/).filter(Boolean)) {
    if (token === ">") child = true;
    else {
      steps.push({ ...compound(token), child });
      child = false;
    }
  }
  return steps;
}

const parse = (selector: string): Step[][] => selector.split(",").map(chainOf);

function fits(e: El, c: Compound): boolean {
  if (c.tag && e.tag !== c.tag) return false;
  if (c.id && e.getAttribute("id") !== c.id) return false;
  if (c.classes.some((k) => !e.classList.contains(k))) return false;
  if (c.attrs.some(([n, v]) => (v === null ? e.getAttribute(n) === null : e.getAttribute(n) !== v))) return false;
  return !c.focusWithin || e.contains(e.doc.activeElement);
}

/** Whether `e` is the `last` step of `chain`, its parent (`>`) or an ancestor (a space) the step before, and so on. */
function matches(e: El, chain: Step[], last = chain.length - 1): boolean {
  const step = chain[last]!;
  if (!fits(e, step)) return false;
  if (last === 0) return true;
  for (let at = e.parent; at; at = at.parent) {
    if (at instanceof El && matches(at, chain, last - 1)) return true;
    if (step.child) return false;
  }
  return false;
}

const camel = (name: string) => name.replace(/-([a-z])/g, (_, c) => c.toUpperCase());
const kebab = (name: string) => name.replace(/[A-Z]/g, (c) => "-" + c.toLowerCase());

export class Txt extends FakeText {
  constructor(data: string) {
    super(data);
    // A text's data is a field of utsikt's FakeText: kept here behind an accessor, so a write is a change.
    let kept = this.data;
    Object.defineProperty(this, "data", {
      get: () => kept,
      set: (value: string) => {
        kept = value;
        const parent = this.parent;
        if (parent instanceof El) (parent.doc as Browser).changed(parent);
      },
    });
  }
  get textContent(): string {
    return this.data;
  }
}

export class El extends FakeElement {
  [prop: string]: unknown;
  override readonly style: PageStyle = new PageStyle();
  readonly classList = {
    contains: (k: string) => this.#classes().includes(k),
    add: (...ks: string[]) => this.#setClasses([...new Set([...this.#classes(), ...ks])]),
    remove: (...ks: string[]) => this.#setClasses(this.#classes().filter((k) => !ks.includes(k))),
    toggle: (k: string, on?: boolean) => {
      const want = on ?? !this.#classes().includes(k);
      if (want) this.classList.add(k);
      else this.classList.remove(k);
      return want;
    },
  };
  readonly dataset: Record<string, string | undefined> = new Proxy({}, {
    get: (_, name: string) => this.getAttribute("data-" + kebab(name)) ?? undefined,
    set: (_, name: string, value: string) => (this.setAttribute("data-" + kebab(name), String(value)), true),
  });
  #classes = () => (this.getAttribute("class") ?? "").split(" ").filter(Boolean);
  #setClasses = (ks: string[]) => this.setAttribute("class", ks.join(" "));

  get tagName(): string {
    return this.tag.toUpperCase();
  }
  /** As in a browser, the class attribute (art.js's DOM sleeve, gone since #262 S5.6, set a mosaic cell's this way). */
  get className(): string {
    return this.getAttribute("class") ?? "";
  }
  set className(text: string) {
    this.setAttribute("class", text);
  }
  /** How far the box is scrolled sideways, which a test sets: 0 for a new box, as in a browser. */
  scrollLeft = 0;
  /** How often a field was asked to report its validity (askText.ts asks before it sends). */
  validityReports = 0;
  /** As a browser checks a text field: a `pattern` must match the whole value; an empty value passes. */
  reportValidity(): boolean {
    this.validityReports++;
    const pattern = this.getAttribute("pattern");
    return !pattern || this.value === "" || new RegExp("^(?:" + pattern + ")$", "u").test(this.value);
  }
  get hidden(): boolean {
    return this.getAttribute("hidden") !== null;
  }
  set hidden(on: boolean) {
    if (on) this.setAttribute("hidden", "");
    else this.removeAttribute("hidden");
  }
  get disabled(): boolean {
    return this.getAttribute("disabled") !== null;
  }
  set disabled(on: boolean) {
    if (on) this.setAttribute("disabled", "");
    else this.removeAttribute("disabled");
  }
  get title(): string {
    return this.getAttribute("title") ?? "";
  }
  set title(text: string) {
    this.setAttribute("title", text);
  }
  get textContent(): string {
    return this.text;
  }
  set textContent(text: string) {
    this.replaceChildren(new Txt(text));
  }
  set innerHTML(html: string) {
    if (html !== "") throw new Error("fakeBrowser: innerHTML is only ever cleared");
    this.replaceChildren();
  }
  get isConnected(): boolean {
    return (this.doc as Browser).body.contains(this);
  }
  get parentElement(): El | null {
    return this.parent as El | null;
  }
  get firstChild() {
    return this.children[0] ?? null;
  }
  #sibling(by: number): El | null {
    const kids = this.parent?.children.filter((c) => c instanceof El) ?? [];
    return (kids[kids.indexOf(this) + by] as El | undefined) ?? null;
  }
  get previousElementSibling(): El | null {
    return this.#sibling(-1);
  }
  get nextElementSibling(): El | null {
    return this.#sibling(1);
  }
  #changed(): void {
    (this.doc as Browser).changed(this);
  }
  /** As in a browser, the value is kept as text (host.js h() sets numbers). */
  override setAttribute(name: string, value: string): void {
    super.setAttribute(name, String(value));
    this.#changed();
  }
  override removeAttribute(name: string): void {
    super.removeAttribute(name);
    this.#changed();
  }
  override insertBefore(...args: Parameters<FakeElement["insertBefore"]>): void {
    super.insertBefore(...args);
    this.#changed();
  }
  override removeChild(...args: Parameters<FakeElement["removeChild"]>): void {
    super.removeChild(...args);
    this.#changed();
  }
  /** The computed style a test gives it (getComputedStyle answers it): a shown block box unless a test says otherwise. */
  computedStyle: { display: string; visibility: string; fontSize?: string } = { display: "block", visibility: "visible" };
  /**
   * As a browser's, from the computed styles tests give: false out of the page, while it or an element above it is
   * `display: none` or [hidden], while it is `display: contents` itself (no box of its own; its children have theirs),
   * and, with `visibilityProperty`, while it or an element above it is `visibility: hidden`. Nothing is laid out,
   * so opacity is not read.
   */
  checkVisibility(options?: { visibilityProperty?: boolean; opacityProperty?: boolean }): boolean {
    if (!this.isConnected || this.computedStyle.display === "contents") return false;
    for (let e: El | null = this; e; e = e.parentElement) {
      if (e.hidden || e.computedStyle.display === "none") return false;
      if (options?.visibilityProperty && e.computedStyle.visibility === "hidden") return false;
    }
    return true;
  }
  /** Nothing is animated here. */
  getAnimations(): Animation[] {
    return [];
  }
  appendChild<N extends FakeText | FakeElement>(node: N): N {
    this.insertBefore(node, null);
    return node;
  }
  append(...nodes: (FakeText | FakeElement | string)[]): void {
    for (const n of nodes) this.appendChild(typeof n === "string" ? new Txt(n) : n);
  }
  replaceChildren(...nodes: (FakeText | FakeElement | string)[]): void {
    for (const c of [...this.children]) this.removeChild(c);
    this.append(...nodes);
  }
  remove(): void {
    this.parent?.removeChild(this);
  }
  hasAttribute(name: string): boolean {
    return this.getAttribute(name) !== null;
  }
  matches(selector: string): boolean {
    return parse(selector).some((chain) => matches(this, chain));
  }
  closest(selector: string): El | null {
    for (let at: FakeElement | null = this; at; at = at.parent) if (at instanceof El && at.matches(selector)) return at;
    return null;
  }
  querySelectorAll(selector: string): El[] {
    const chains = parse(selector);
    const below = (e: FakeElement): El[] =>
      e.children.flatMap((c) => (c instanceof El ? [...(chains.some((ch) => matches(c, ch)) ? [c] : []), ...below(c)] : []));
    return below(this);
  }
  querySelector(selector: string): El | null {
    return this.querySelectorAll(selector)[0] ?? null;
  }
  get clientWidth(): number {
    return 0;
  }
  // utsikt's fake records each call's options (focusCalls, scrolls), as the browser's take them.
  override focus(options?: FocusOptions): void {
    super.focus(options && { preventScroll: !!options.preventScroll });
  }
}

/** How many frames in a row a page that settles may ask for (Browser.animate). */
const SETTLES_IN = 100;

export class Browser extends FakeDocument {
  readonly body: El = new El(this, "body");
  /** The root element: its font size is a browser's default, 16px, unless a test says otherwise (a larger text size). */
  readonly documentElement: El = Object.assign(new El(this, "html"), { computedStyle: { display: "block", visibility: "visible", fontSize: "16px" } });
  /** What the page asked requestAnimationFrame for; utsikt's own `frame` and `tick` (autoscroll) are dom.ts's. */
  readonly animations: ((t: number) => void)[] = [];
  readonly watchers = new Set<() => void>();
  /** The observers told of changes as they happen (`{ mutations: "recorded" }`): each node it watches, and what to tell. */
  readonly recorders = new Set<{ target: FakeElement; changed: (node: FakeElement) => void }>();
  /**
   * Every renderer's resize observer that watches a node, not only the last one made (utsikt's `resizer`): a page
   * of roots has many. One that watches none (its root stopped) is let go until it observes again.
   */
  readonly #resizers = new Set<FakeObserver<unknown>>();
  constructor() {
    super();
    const make = this.observers.resize;
    this.observers.resize = (seen) => {
      make(seen);
      const made = this.resizer! as FakeObserver<unknown>;
      return {
        observe: (node) => (made.observe(node), void this.#resizers.add(made)),
        unobserve: (node) => {
          made.unobserve(node);
          if (!made.nodes.length) this.#resizers.delete(made);
        },
      };
    };
  }
  /** How many resize observers watch a node now. */
  get watching(): number {
    return this.#resizers.size;
  }
  /** What a browser does after a draw: every observer tells what changed. */
  override deliver(): void {
    for (const r of this.#resizers) r.deliver();
    this.intersector?.deliver();
  }
  /** `node` changed (a child, an attribute or a text of it): every recorder watching a node that holds it is told. */
  changed(node: FakeElement): void {
    for (const r of this.recorders) if (r.target.contains(node)) r.changed(node);
  }
  override createElement(tag: string): El {
    return new El(this, tag);
  }
  override createElementNS(namespace: string | null, tag: string): El {
    return new El(this, tag, namespace);
  }
  override createTextNode(data: string): Txt {
    return new Txt(data);
  }
  querySelector(selector: string): El | null {
    return this.body.matches(selector) ? this.body : this.body.querySelector(selector);
  }
  querySelectorAll(selector: string): El[] {
    return this.body.querySelectorAll(selector);
  }
  /**
   * Runs the animation frames asked for, and those they ask for, until the page asks for none. A page
   * that asks for a frame in every frame, as a drag held at an edge autoscrolls, never settles: that is
   * said, never run for ever; such a test runs one frame at a time (`step`).
   */
  animate(): void {
    for (let frames = 0; this.animations.length; frames++) {
      if (frames === SETTLES_IN) throw new Error("the page asked for a frame in each of " + SETTLES_IN + " frames: step it a frame at a time");
      this.step();
    }
  }
  /** Runs the animation frames asked for until now: one frame of the page's. */
  step(): void {
    const t = performance.now(); // as a browser, the frame's time: the page's clock
    this.animations.splice(0).forEach((f) => f(t));
  }
  /** Tells the page watchers that the page changed, then runs the frames. */
  mutated(): void {
    [...this.watchers].forEach((w) => w());
    this.animate();
  }
  /** Element `tag` with `attrs` and `kids`, as markup would make it. */
  el(tag: string, attrs: Record<string, string> = {}, ...kids: El[]): El {
    const e = this.createElement(tag);
    for (const [k, v] of Object.entries(attrs)) e.setAttribute(k, v);
    e.append(...kids);
    return e;
  }
}

/**
 * A MutationObserver as a browser's: told, in a microtask, of the changes under the node it
 * observes (once per batch of changes; the records hold the changed nodes).
 */
function recordingObserver(doc: Browser) {
  return class {
    #tell: (records: { target: FakeElement }[]) => void;
    #records: { target: FakeElement }[] = [];
    #watching: { target: FakeElement; changed: (node: FakeElement) => void }[] = [];
    constructor(tell: (records: { target: FakeElement }[]) => void) {
      this.#tell = tell;
    }
    observe(target: FakeElement) {
      const w = {
        target,
        changed: (node: FakeElement) => {
          if (!this.#records.length) queueMicrotask(() => this.#deliver());
          this.#records.push({ target: node });
        },
      };
      this.#watching.push(w);
      doc.recorders.add(w);
    }
    #deliver() {
      const records = this.#records.splice(0);
      if (records.length) this.#tell(records);
    }
    takeRecords() {
      return this.#records.splice(0);
    }
    disconnect() {
      for (const w of this.#watching) doc.recorders.delete(w);
      this.#watching = [];
      this.#records = [];
    }
  };
}

/**
 * A custom property's computed value, as a browser inherits it: set on `e` (style.setProperty), else on the nearest
 * element above it that sets it, else "" (no style sheet is read here).
 */
function inherited(e: El, name: string): string {
  for (let at: FakeElement | null = e; at; at = at.parent) {
    const value = at.style.getPropertyValue(name);
    if (value) return value;
  }
  return "";
}

/** The page's `Node`, as `install` gives it: `instanceof Node` holds for the fake's elements and texts. */
export const FakeNodeClass = { [Symbol.hasInstance]: (x: unknown) => x instanceof FakeElement || x instanceof FakeText };

/** Makes `doc` the page's document, with the window, frames, timers (never run) and watchers it needs. */
export function install(doc: Browser, opts: { mutations?: "told" | "recorded" } = {}): void {
  const g = globalThis as Record<string, unknown>;
  g.document = doc;
  g.Node = FakeNodeClass;
  g.window = { scrollY: 0, innerHeight: 800, scrollTo() {}, scrollBy() {}, addEventListener() {}, removeEventListener() {} };
  g.requestAnimationFrame = (f: (t: number) => void) => doc.animations.push(f);
  g.cancelAnimationFrame = () => {};
  g.getComputedStyle = (e: El) => Object.assign(Object.create(e.computedStyle), { getPropertyValue: (name: string) => inherited(e, name) });
  g.setTimeout = () => 0;
  g.clearTimeout = () => {};
  g.MutationObserver = opts.mutations === "recorded" ? recordingObserver(doc) : class {
    #changed: () => void;
    constructor(changed: () => void) {
      this.#changed = changed;
    }
    observe() {
      doc.watchers.add(this.#changed);
    }
    disconnect() {
      doc.watchers.delete(this.#changed);
    }
  };
}
