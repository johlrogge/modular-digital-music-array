// Copied from utsikt v0.31.0. Change it there, not here. To update, read UPDATING.md there.
// The part of the DOM that the reconciler uses, in memory. Like in a browser, taking a
// node out of the document drops the focus inside it, even when it is put straight back,
// and only a field, a button, a link or an element with a tabindex can have the focus.
// `click`, `press`, `pointer` and `wheel` send an event up through the parents to the
// document. A key has no default action here: Tab moves the focus only if a listener
// moves it.

import type {
  HostDocument,
  HostElement,
  HostNode,
  HostObserver,
  HostObservers,
  HostText,
  HostViewport,
  Listening,
} from "../../static/js/ui/reconcile.ts";
import type { Size } from "../../static/js/ui/view.ts";

/** A passive listener's `preventDefault` does nothing, as in a browser. */
type Listeners = {
  type: string;
  listener: (event: Event) => void;
  passive?: boolean;
  capture?: boolean;
}[];

class FakeNode implements HostNode {
  parent: FakeElement | null = null;
  /** Its place among its parent's children, so that a big list is quick to walk. */
  index = 0;

  get nextSibling(): FakeNode | null {
    return this.parent?.children[this.index + 1] ?? null;
  }

  contains(other: HostNode | null): boolean {
    return other === this;
  }
}

export class FakeText extends FakeNode implements HostText {
  constructor(public data: string) {
    super();
  }
}

export class FakeElement extends FakeNode implements HostElement {
  readonly children: FakeNode[] = [];
  readonly attributes = new Map<string, string>();
  readonly listeners: Listeners = [];
  /** The size of its content box, and whether it is in view, for the observers. */
  size: Size = { width: 0, height: 0 };
  inView = false;
  /** Custom properties, as `style.setProperty` leaves them. */
  readonly style = new FakeStyle();
  /** How often `value` was written by the page, as opposed to `type`. */
  valueWrites = 0;
  /** The options of each `focus` call, and of each `scrollIntoView`, in order. */
  readonly focusCalls: ({ preventScroll: boolean } | undefined)[] = [];
  readonly scrolls: { block: "nearest" }[] = [];
  #value = "";

  /** Whether `getContext("2d")` gives a context, which a test may turn off. */
  hasContext = true;
  /**
   * What was done to the canvas: each set of its backing size, which resets the
   * context in a browser, and each call and property set on the context, in order.
   */
  readonly drawn: [string, ...unknown[]][] = [];
  #width = 0;
  #height = 0;

  get width(): number {
    return this.#width;
  }

  set width(width: number) {
    this.#width = width;
    this.drawn.push(["width", width]);
  }

  get height(): number {
    return this.#height;
  }

  set height(height: number) {
    this.#height = height;
    this.drawn.push(["height", height]);
  }
  #context: CanvasRenderingContext2D | null = null;

  /** A context that records into `drawn`, the same one each time. */
  getContext(kind: "2d"): CanvasRenderingContext2D | null {
    if (kind !== "2d" || !this.hasContext) return null;
    const { drawn } = this;
    this.#context ??= new Proxy({}, {
      get: (_, name) => (...args: unknown[]) =>
        drawn.push([String(name), ...args]),
      set: (_, name, value) => (drawn.push([String(name), value]), true),
    }) as CanvasRenderingContext2D;
    return this.#context;
  }

  constructor(
    readonly doc: FakeDocument,
    readonly tag: string,
    readonly namespaceURI: string | null = "http://www.w3.org/1999/xhtml",
  ) {
    super();
  }

  /**
   * An option keeps its value as an attribute, and without one its text is the value. A
   * select's value is that of its chosen option.
   */
  get value(): string {
    if (this.tag === "select") return this.#option()?.value ?? "";
    return this.tag === "option"
      ? this.getAttribute("value") ?? this.text
      : this.#value;
  }

  set value(value: string) {
    if (this.getAttribute("type") === "file" && value !== "") {
      throw new Error(
        "InvalidStateError: a file field's value can only be cleared",
      );
    }
    if (this.tag === "option") this.setAttribute("value", value);
    else if (this.tag === "select") this.#choose(value);
    else this.#value = value;
    this.valueWrites++;
  }

  /**
   * The option that the page or the user chose last, or `null` for a value that no
   * option has, which leaves nothing selected; `undefined` before any choice.
   */
  #chosen: FakeElement | null | undefined;

  // As in a browser: the chosen option while it is still one of the select's. Before a
  // choice, or once the chosen option is removed, HTML's reset: the last option with the
  // `selected` attribute, or else the first that is not disabled.
  #option(): FakeElement | undefined {
    const options = this.#options();
    if (this.#chosen === null) return undefined;
    if (this.#chosen && options.includes(this.#chosen)) return this.#chosen;
    return options.findLast((option) => option.attributes.has("selected")) ??
      options.find((option) => !option.attributes.has("disabled"));
  }

  #options(): FakeElement[] {
    return this.children.filter((child): child is FakeElement =>
      child instanceof FakeElement && child.tag === "option"
    );
  }

  #choose(value: string): void {
    this.#chosen = this.#options().find((option) => option.value === value) ??
      null;
  }

  /** What a user does: pick an option of a select, which tells with `change`. */
  choose(value: string): void {
    this.#choose(value);
    this.fire("input");
    this.fire("change");
  }

  /** As in a browser, the property reflects the `inert` attribute. */
  get inert(): boolean {
    return this.attributes.has("inert");
  }

  set inert(on: boolean) {
    if (on) this.attributes.set("inert", "");
    else this.attributes.delete("inert");
  }

  get name(): string {
    return this.getAttribute("name") ?? "";
  }

  override contains(other: HostNode | null): boolean {
    for (let at = other as FakeNode | null; at; at = at.parent) {
      if (at === this) return true;
    }
    return false;
  }

  #reindex(from: number): void {
    this.children.slice(from).forEach((child, i) => child.index = from + i);
  }

  getAttribute(name: string): string | null {
    this.doc.touches++;
    return this.attributes.get(name) ?? null;
  }

  setAttribute(name: string, value: string): void {
    this.doc.touches++;
    this.attributes.set(name, value);
    if (name === "id") this.doc.ids.add(this);
  }

  removeAttribute(name: string): void {
    this.doc.touches++;
    this.attributes.delete(name);
  }

  /** The renderer adds no capturing listener to an element: all hear the bubbling. */
  addEventListener(
    type: string,
    listener: (event: Event) => void,
    options: Listening = {},
  ): void {
    const { passive = false, capture = false } = options;
    this.listeners.push({ type, listener, passive, capture });
  }

  /** As in a browser, found by type, listener and capture; `passive` doesn't matter. */
  removeEventListener(
    type: string,
    listener: (event: Event) => void,
    options: Listening = {},
  ): void {
    const capture = options.capture ?? false;
    const at = this.listeners.findIndex((l) =>
      l.type === type && l.listener === listener && l.capture === capture
    );
    if (at >= 0) this.listeners.splice(at, 1);
  }

  insertBefore(node: FakeNode, before: FakeNode | null): void {
    this.doc.touches++;
    node.parent?.removeChild(node);
    const at = before === null
      ? this.children.length
      : before.parent === this
      ? before.index
      : -1;
    if (at < 0) throw new Error("insertBefore: not a child");
    this.children.splice(at, 0, node);
    node.parent = this;
    this.#reindex(at);
    if (node instanceof FakeElement) node.#removed = false;
  }

  removeChild(node: FakeNode): void {
    this.doc.touches++;
    const at = node.parent === this ? node.index : -1;
    if (at < 0) throw new Error("removeChild: not a child");
    if (node.contains(this.doc.activeElement)) this.doc.activeElement = null;
    this.children.splice(at, 1);
    node.parent = null;
    this.#reindex(at);
    if (node instanceof FakeElement) node.#removed = true;
    // As in a browser, a node that leaves the document loses its pointers' capture.
    for (const [id, at] of this.doc.pointers) {
      if (!at || !node.contains(at)) continue;
      this.doc.pointers.set(id, null);
      this.doc.dispatch(null, "lostpointercapture", { pointerId: id });
    }
  }

  // Taken out of a parent: a node is in the document unless it, or the top above it, is.
  #removed = false;

  get connected(): boolean {
    return this.parent ? this.parent.connected : !this.#removed;
  }

  focus(options?: { preventScroll: boolean }): void {
    this.focusCalls.push(options);
    const field = ["input", "textarea", "button", "select"].includes(this.tag);
    const can = this.parent !== null && !this.attributes.has("disabled") &&
      (field || this.attributes.has("tabindex") ||
        (this.tag === "a" && this.attributes.has("href")));
    if (!can || this.doc.activeElement === this) return;
    const left = this.doc.activeElement;
    this.doc.activeElement = this;
    // As in a browser: blur and focusout on the element left, then focus and focusin.
    if (left instanceof FakeElement) {
      left.fire("blur");
      this.doc.dispatch(left, "focusout");
    }
    this.fire("focus");
    this.doc.dispatch(this, "focusin");
  }

  /** Only records the call: the fake has no layout to scroll. */
  scrollIntoView(options: { block: "nearest" }): void {
    this.scrolls.push(options);
  }

  /** What a user does: leave the field, so that nothing has the focus. */
  blur(): void {
    if (this.doc.activeElement !== this) return;
    this.doc.activeElement = null;
    this.fire("blur");
  }

  /** The selected part of a field's text, as start and end, once `select` ran. */
  selection: readonly [number, number] | null = null;

  select(): void {
    this.selection = [0, this.value.length];
  }

  /**
   * Where the element is on the page, which a test sets. As in a browser, its client
   * rect is that less the window's scroll.
   */
  rect = { x: 0, y: 0, width: 0, height: 0 };

  getBoundingClientRect(): FakeRect {
    const { x, y, width, height } = this.rect;
    return new FakeRect(x, y - this.doc.viewport.scrollY, width, height);
  }

  /** How high its content is, and its box; a test sets them. */
  scrollHeight = 0;
  clientHeight = 0;
  #scrollTop = 0;

  /** As in a browser, kept between 0 and as far as the content goes. */
  get scrollTop(): number {
    return this.#scrollTop;
  }

  set scrollTop(top: number) {
    const end = Math.max(0, this.scrollHeight - this.clientHeight);
    this.#scrollTop = Math.min(end, Math.max(0, top));
  }

  /** The pointer captured here, until it is up or the node leaves the document. */
  get captured(): number | null {
    const at = [...this.doc.pointers].find(([, el]) => el === this);
    return at?.[0] ?? null;
  }

  hasPointerCapture(pointerId: number): boolean {
    return this.doc.pointers.get(pointerId) === this;
  }

  setPointerCapture(pointerId: number): void {
    if (!this.connected) {
      throw new Error("InvalidStateError: not in the document");
    }
    // As in a browser, a pointer that isn't pressed, such as a hovering mouse, isn't
    // captured, and the element that held it gets lostpointercapture.
    const { pointers } = this.doc;
    if (!pointers.has(pointerId)) return;
    const held = pointers.get(pointerId);
    pointers.set(pointerId, this);
    if (held && held !== this) {
      this.doc.dispatch(held, "lostpointercapture", { pointerId });
    }
  }

  /**
   * What a user does with a pointer over the element. As in a browser, a touch is
   * captured by the element it begins on, a captured pointer's events go to the element
   * that captured it, and that element gets `lostpointercapture` when it is up.
   */
  pointer(type: PointerType, init: PointerInit = {}): FakeEvent {
    const { pointers } = this.doc;
    const id = init.pointerId ?? 1;
    if (type === "pointerdown") {
      pointers.set(id, init.pointerType === "touch" ? this : null);
    }
    // The buttons pressed: 1 from the down to the up, 0 for a hovering move.
    const pressed = pointers.has(id) &&
      (type === "pointerdown" || type === "pointermove");
    const props = {
      clientX: 0,
      clientY: 0,
      pointerId: 1,
      pointerType: "mouse",
      button: 0,
      buttons: pressed ? 1 : 0,
      ...init,
    };
    const event = this.doc.dispatch(pointers.get(id) ?? this, type, props);
    if (type === "pointerup" || type === "pointercancel") {
      const lost = pointers.get(id);
      pointers.delete(id);
      if (lost) this.doc.dispatch(lost, "lostpointercapture", props);
    }
    return event;
  }

  /** What a user does: turn a wheel, or scroll on a trackpad, over the element. */
  wheel(init: WheelInit = {}): FakeEvent {
    return this.doc.dispatch(this, "wheel", {
      deltaX: 0,
      deltaY: 0,
      deltaMode: 0,
      ctrlKey: false,
      clientX: 0,
      ...init,
    });
  }

  /** What a user does: click the element. The focus stays where it is. */
  click(): FakeEvent {
    return this.doc.dispatch(this, "click");
  }

  /** Sends an event to the node's own listeners. */
  fire(type: string, props: object = {}): void {
    const event = { type, currentTarget: this, ...props } as unknown as Event;
    for (const l of this.listeners) if (l.type === type) l.listener(event);
  }

  /** What a user does: focus the field and change its text. */
  type(text: string): void {
    this.focus();
    this.#value = text;
    this.fire("input");
  }

  get text(): string {
    return this.children.map((child) =>
      child instanceof FakeElement ? child.text : (child as FakeText).data
    ).join("");
  }

  /** Every element below this one with the tag, in document order. */
  all(tag: string): FakeElement[] {
    return this.children.flatMap((child) =>
      child instanceof FakeElement
        ? [...(child.tag === tag ? [child] : []), ...child.all(tag)]
        : []
    );
  }
}

/**
 * The custom properties of an element. As in a browser, a value is trimmed, an empty one
 * removes the property, and one that can't be parsed (a `;` or a bracket that is not
 * closed, outside quotes, or `!important`) is ignored.
 */
export class FakeStyle {
  readonly properties = new Map<string, string>();
  /** How often a value was set, ignored ones too. */
  writes = 0;
  getPropertyValue(name: string): string {
    return this.properties.get(name) ?? "";
  }
  setProperty(name: string, value: string): void {
    this.writes++;
    const trimmed = value.trim();
    if (trimmed === "") this.properties.delete(name);
    else if (parses(trimmed)) this.properties.set(name, trimmed);
  }
  removeProperty(name: string): string {
    const value = this.getPropertyValue(name);
    this.properties.delete(name);
    return value;
  }
}

function parses(value: string): boolean {
  const open: string[] = [];
  if (/!\s*important$/i.test(value)) return false;
  let quote: string | null = null;
  let escaped = false;
  for (const c of value) {
    if (escaped) escaped = false;
    else if (c === "\\") escaped = true;
    else if (quote) {
      if (c === quote) quote = null;
    } else if (c === '"' || c === "'") quote = c;
    else if ("([{".includes(c)) open.push(c);
    else if (")]}".includes(c)) {
      if (open.pop() !== "([{"[")]}".indexOf(c)]) return false;
    } else if (c === ";" && open.length === 0) return false;
  }
  return quote === null && open.length === 0;
}

/** Whether `a` comes before `b` in the same tree, in document order. */
function precedes(a: FakeNode, b: FakeNode): boolean {
  const path = (n: FakeNode): FakeNode[] =>
    n.parent ? [...path(n.parent), n] : [n];
  const [pa, pb] = [path(a), path(b)];
  if (pa[0] !== pb[0]) return false;
  const at = pa.findIndex((n, i) => n !== pb[i]);
  if (at < 0) return pa.length < pb.length;
  return at < pb.length && pa[at]!.index < pb[at]!.index;
}

/** The part of an event that listeners read, with what they did to it. */
export interface FakeEvent {
  readonly type: string;
  readonly target: FakeNode | null;
  currentTarget: FakeElement | FakeDocument;
  defaultPrevented: boolean;
  preventDefault(): void;
  /** Set by both stops: the event goes to no node after the one it is at. */
  propagationStopped: boolean;
  stopPropagation(): void;
  /** Also keeps the event from the rest of the listeners where it is. */
  stopImmediatePropagation(): void;
}

export type PointerType = `pointer${"down" | "move" | "up" | "cancel"}`;

/** What a pointer event tells, each with a default. */
export type PointerInit = Partial<
  Pick<
    PointerEvent,
    "clientX" | "clientY" | "pointerId" | "pointerType" | "button" | "buttons"
  >
>;

/** What a wheel event tells, each with a default. */
export type WheelInit = Partial<
  Pick<WheelEvent, "deltaX" | "deltaY" | "deltaMode" | "ctrlKey" | "clientX">
>;

type Entry<K extends keyof HostObservers> = Parameters<
  Parameters<HostObservers[K]>[0]
>[0][number];

/**
 * As in a browser, an observer tells of a node when it starts to observe it, and then
 * when what it tells changes, in one batch per `deliver`.
 */
export class FakeObserver<E> implements HostObserver {
  // What it last told of each node, as JSON, and "" before it told anything.
  readonly #told = new Map<HostNode, string>();
  constructor(
    readonly seen: (entries: readonly E[]) => void,
    readonly entryOf: (el: FakeElement) => E,
  ) {}
  get nodes(): HostNode[] {
    return [...this.#told.keys()];
  }
  observe(node: HostNode): void {
    if (!this.#told.has(node)) this.#told.set(node, "");
  }
  unobserve(node: HostNode): void {
    this.#told.delete(node);
  }
  deliver(): void {
    const entries = [...this.#told].flatMap(([el, told]) => {
      const entry = this.entryOf(el as FakeElement);
      const now = JSON.stringify({ ...entry, target: null });
      return now === told ? [] : (this.#told.set(el, now), [entry]);
    });
    if (entries.length > 0) this.seen(entries);
  }
}

/** The window: its height, how far the page is scrolled, and its listeners. */
/** As a browser's DOMRect: its sides are getters, so a spread of it is empty. */
export class FakeRect {
  readonly #x: number;
  readonly #y: number;
  readonly #width: number;
  readonly #height: number;

  constructor(x: number, y: number, width: number, height: number) {
    this.#x = x;
    this.#y = y;
    this.#width = width;
    this.#height = height;
  }

  get x(): number {
    return this.#x;
  }
  get y(): number {
    return this.#y;
  }
  get width(): number {
    return this.#width;
  }
  get height(): number {
    return this.#height;
  }
  get left(): number {
    return this.#x;
  }
  get top(): number {
    return this.#y;
  }
  get right(): number {
    return this.#x + this.#width;
  }
  get bottom(): number {
    return this.#y + this.#height;
  }
}

export class FakeViewport implements HostViewport {
  innerHeight = 0;
  scrollY = 0;
  devicePixelRatio = 1;
  /** How high the page is, for `scrollTo`; endless unless a test sets it. */
  pageHeight = Infinity;
  readonly listeners: (Listeners[number] & { passive: boolean })[] = [];

  addEventListener(
    type: string,
    listener: (event: Event) => void,
    options?: { passive?: true },
  ): void {
    this.listeners.push({ type, listener, passive: options?.passive ?? false });
  }

  removeEventListener(type: string, listener: (event: Event) => void): void {
    const at = this.listeners.findIndex((l) =>
      l.type === type && l.listener === listener
    );
    if (at >= 0) this.listeners.splice(at, 1);
  }

  /** What a user does: scroll the page so that its top is `y` px above the window's. */
  scroll(y: number): void {
    this.scrollY = y;
    this.#fire("scroll");
  }

  /** As in a browser: kept between 0 and the page's end, and heard if it moved. */
  scrollTo(_x: number, y: number): void {
    const end = Math.max(0, this.pageHeight - this.innerHeight);
    const to = Math.min(end, Math.max(0, y));
    if (to !== this.scrollY) this.scroll(to);
  }

  /** What a user does: make the window `height` px high. */
  resize(height: number): void {
    this.innerHeight = height;
    this.#fire("resize");
  }

  #fire(type: string): void {
    const event = { type, currentTarget: this } as unknown as Event;
    for (const l of [...this.listeners]) if (l.type === type) l.listener(event);
  }
}

/** The keys held with a press. */
export interface Held {
  readonly shiftKey?: boolean;
  readonly ctrlKey?: boolean;
  readonly metaKey?: boolean;
  readonly altKey?: boolean;
}

export class FakeDocument implements HostDocument {
  activeElement: FakeNode | null = null;
  readonly listeners: Listeners = [];
  /** The listeners added with `{ capture: true }`, which get an event first. */
  readonly capturing: Listeners = [];
  /** The pointers that are down, each with the element that captured it, if one did. */
  readonly pointers = new Map<number, FakeElement | null>();
  /**
   * How often an attribute was read, set or removed, and a child inserted or removed. A
   * move counts twice: `insertBefore` removes the node from where it was first.
   */
  touches = 0;

  /** The last observer made of each kind. */
  resizer: FakeObserver<Entry<"resize">> | undefined;
  intersector: FakeObserver<Entry<"intersect">> | undefined;
  readonly observers: HostObservers = {
    resize: (seen) =>
      this.resizer = new FakeObserver<Entry<"resize">>(seen, (el) => ({
        target: el,
        contentRect: el.size,
      })),
    intersect: (seen) =>
      this.intersector = new FakeObserver<Entry<"intersect">>(seen, (el) => ({
        target: el,
        isIntersecting: el.inView,
      })),
  };

  readonly viewport = new FakeViewport();

  /** The callbacks that `frame` queued, for the next `tick`. */
  readonly frames: (() => void)[] = [];

  frame(callback: () => void): void {
    this.frames.push(callback);
  }

  /** What a browser does before a repaint: runs the frames queued until now. */
  tick(): void {
    for (const callback of this.frames.splice(0)) callback();
  }

  /** What a browser does after a draw: the observers tell what changed. */
  deliver(): void {
    this.resizer?.deliver();
    this.intersector?.deliver();
  }

  /** What a browser does when the content box of `el` changes size. */
  resize(el: FakeElement, size: Size): void {
    el.size = size;
    this.deliver();
  }

  /** What a user does: scroll `el` into view, or out of it. */
  show(el: FakeElement, inView = true): void {
    el.inView = inView;
    this.deliver();
  }

  addEventListener(
    type: string,
    listener: (event: Event) => void,
    options?: { capture: true },
  ): void {
    (options?.capture ? this.capturing : this.listeners).push({
      type,
      listener,
    });
  }

  removeEventListener(
    type: string,
    listener: (event: Event) => void,
    options?: { capture: true },
  ): void {
    const list = options?.capture ? this.capturing : this.listeners;
    const at = list.findIndex((l) =>
      l.type === type && l.listener === listener
    );
    if (at >= 0) list.splice(at, 1);
  }

  /**
   * Sends an event to the document's capturing listeners, then from `target` up through
   * its parents, and then to the document.
   */
  dispatch(
    target: FakeNode | null,
    type: string,
    props: object = {},
  ): FakeEvent {
    let immediate = false;
    let passive = false;
    const event: FakeEvent = {
      type,
      target,
      currentTarget: this,
      defaultPrevented: false,
      preventDefault() {
        if (!passive) this.defaultPrevented = true;
      },
      propagationStopped: false,
      stopPropagation() {
        this.propagationStopped = true;
      },
      stopImmediatePropagation() {
        this.propagationStopped = true;
        immediate = true;
      },
      ...props,
    };
    const path: FakeElement[] = [];
    for (let node = target; node; node = node.parent) {
      if (node instanceof FakeElement) path.push(node);
    }
    const phases: [FakeElement | FakeDocument, Listeners][] = [
      [this, this.capturing],
      ...path.map((node): [FakeElement, Listeners] => [node, node.listeners]),
      [this, this.listeners],
    ];
    for (const [at, listeners] of phases) {
      event.currentTarget = at;
      // As in a browser: a listener removed during the event is skipped, and the
      // others are all heard.
      for (const l of [...listeners]) {
        if (immediate) break;
        if (l.type === type && listeners.includes(l)) {
          passive = l.passive ?? false;
          l.listener(event as unknown as Event);
        }
      }
      if (event.propagationStopped) break;
    }
    return event;
  }

  /** What a user does: press a key, which goes to the element with the focus. */
  press(key: string, held: Held = {}): FakeEvent {
    return this.dispatch(this.activeElement, "keydown", {
      key,
      shiftKey: false,
      ctrlKey: false,
      metaKey: false,
      altKey: false,
      ...held,
    });
  }

  createElement(tag: string): FakeElement {
    return new FakeElement(this, tag);
  }

  createElementNS(namespace: string | null, tag: string): FakeElement {
    return new FakeElement(this, tag, namespace);
  }

  createTextNode(data: string): FakeText {
    return new FakeText(data);
  }

  /** The elements ever given an id; one counts while it is in the document with it. */
  readonly ids = new Set<FakeElement>();

  /** As in a browser, the first in document order; trees apart, the first given it. */
  getElementById(id: string): FakeElement | null {
    const found = [...this.ids].filter((el) =>
      el.connected && el.attributes.get("id") === id
    );
    return found.reduce<FakeElement | null>(
      (first, el) => first && !precedes(el, first) ? first : el,
      null,
    );
  }
}
