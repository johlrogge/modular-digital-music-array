// Copied from utsikt v0.12.0. Change it there, not here. To update, read UPDATING.md there.
// The part of the DOM that the reconciler uses, in memory. Like in a browser, taking a
// node out of the document drops the focus inside it, even when it is put straight back,
// and only a field, a button, a link or an element with a tabindex can have the focus.
// `click` and `press` send an event up through the parents to the document. A key has
// no default action here: Tab moves the focus only if a listener moves it.

import type {
  HostDocument,
  HostElement,
  HostNode,
  HostText,
} from "../../static/js/ui/reconcile.ts";

type Listeners = { type: string; listener: (event: Event) => void }[];

class FakeNode implements HostNode {
  parent: FakeElement | null = null;

  get nextSibling(): FakeNode | null {
    const siblings = this.parent?.children ?? [];
    return siblings[siblings.indexOf(this) + 1] ?? null;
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
  /** Custom properties, as `style.setProperty` leaves them. */
  readonly style = new FakeStyle();
  /** How often `value` was written by the page, as opposed to `type`. */
  valueWrites = 0;
  #value = "";

  constructor(
    readonly doc: FakeDocument,
    readonly tag: string,
    readonly namespaceURI: string | null = "http://www.w3.org/1999/xhtml",
  ) {
    super();
  }

  /** An option keeps its value as an attribute, and without one its text is the value. */
  get value(): string {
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
    else this.#value = value;
    this.valueWrites++;
  }

  get name(): string {
    return this.getAttribute("name") ?? "";
  }

  override contains(other: HostNode | null): boolean {
    return other === this || this.children.some((c) => c.contains(other));
  }

  getAttribute(name: string): string | null {
    return this.attributes.get(name) ?? null;
  }

  setAttribute(name: string, value: string): void {
    this.attributes.set(name, value);
  }

  removeAttribute(name: string): void {
    this.attributes.delete(name);
  }

  addEventListener(type: string, listener: (event: Event) => void): void {
    this.listeners.push({ type, listener });
  }

  insertBefore(node: FakeNode, before: FakeNode | null): void {
    node.parent?.removeChild(node);
    const at = before === null
      ? this.children.length
      : this.children.indexOf(before);
    if (at < 0) throw new Error("insertBefore: not a child");
    this.children.splice(at, 0, node);
    node.parent = this;
  }

  removeChild(node: FakeNode): void {
    const at = this.children.indexOf(node);
    if (at < 0) throw new Error("removeChild: not a child");
    if (node.contains(this.doc.activeElement)) this.doc.activeElement = null;
    this.children.splice(at, 1);
    node.parent = null;
  }

  focus(): void {
    const field = ["input", "textarea", "button", "select"].includes(this.tag);
    const can = this.parent !== null && !this.attributes.has("disabled") &&
      (field || this.attributes.has("tabindex") ||
        (this.tag === "a" && this.attributes.has("href")));
    if (!can || this.doc.activeElement === this) return;
    const left = this.doc.activeElement;
    this.doc.activeElement = this;
    if (left instanceof FakeElement) left.fire("blur");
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
    const event: FakeEvent = {
      type,
      target,
      currentTarget: this,
      defaultPrevented: false,
      preventDefault() {
        this.defaultPrevented = true;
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
}
