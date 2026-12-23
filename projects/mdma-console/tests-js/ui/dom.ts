// Copied from utsikt v0.6.0. Change it there, not here. To update, read UPDATING.md there.
// The part of the DOM that the reconciler uses, in memory. Like in a browser, taking a
// node out of the document drops the focus inside it, even when it is put straight back,
// and only a field, a button, a link or an element with a tabindex can have the focus.

import type {
  HostDocument,
  HostElement,
  HostNode,
  HostText,
} from "../../static/js/ui/reconcile.ts";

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
  readonly listeners: { type: string; listener: (event: Event) => void }[] = [];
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
    if (can) this.doc.activeElement = this;
  }

  /** Sends an event to the node's own listeners. */
  fire(type: string, props: object = {}): void {
    const event = { type, currentTarget: this, ...props } as unknown as Event;
    for (const l of this.listeners) if (l.type === type) l.listener(event);
  }

  /** What a user does: focus the field and change its text. */
  type(text: string): void {
    this.doc.activeElement = this;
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

export class FakeDocument implements HostDocument {
  activeElement: FakeNode | null = null;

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
