// Copied from utsikt v0.2.1. Change it there, not here. To update, read UPDATING.md there.
// Makes a node tree match a view. Nodes are matched by tag and key, or by tag and order
// when there is no key. A matched node is kept, and moved if needed, never recreated.

import type { Element, SvgTags, Tag, Tagged, View } from "./view.js";

/** The part of the DOM the reconciler uses. */
export interface HostNode {
  readonly nextSibling: HostNode | null;
  contains(other: HostNode | null): boolean;
}

export interface HostText extends HostNode {
  data: string;
}

export interface HostElement extends HostNode {
  readonly namespaceURI: string | null;
  getAttribute(name: string): string | null;
  setAttribute(name: string, value: string): void;
  removeAttribute(name: string): void;
  addEventListener(type: string, listener: (event: Event) => void): void;
  insertBefore(node: HostNode, before: HostNode | null): unknown;
  removeChild(node: HostNode): unknown;
}

export interface HostDocument {
  readonly activeElement: HostNode | null;
  createElementNS(namespace: string | null, tag: string): HostElement;
  createTextNode(data: string): HostText;
}

/** The namespace of each tag that doesn't have the root's. */
const namespaces:
  & Readonly<Record<keyof SvgTags, string>>
  & { readonly [T in Tag]?: string } = {
    svg: "http://www.w3.org/2000/svg",
    use: "http://www.w3.org/2000/svg",
  };

type Mounted<A extends Tagged> = MountedElement<A> | MountedText;

interface MountedText {
  readonly identity: string;
  readonly node: HostText;
}

interface MountedElement<A extends Tagged> {
  readonly identity: string;
  readonly node: HostElement;
  readonly listening: Set<string>;
  attrs: Element<A>["attrs"];
  on: Element<A>["on"];
  children: readonly Mounted<A>[];
}

/** Returns a function that makes the children of `root` match the views it is given. */
export function renderer<A extends Tagged>(
  root: HostElement,
  doc: HostDocument,
  dispatch: (action: A) => void,
): (views: readonly View<A>[]) => void {
  const top = emptyElement("root", root);
  return (views) => patchChildren(top, views);

  function emptyElement(
    identity: string,
    node: HostElement,
  ): MountedElement<A> {
    return {
      identity,
      node,
      listening: new Set(),
      attrs: {},
      on: {},
      children: [],
    };
  }

  function create(view: View<A>): Mounted<A> {
    const identity = identityOf(view);
    if (typeof view === "string") {
      return { identity, node: doc.createTextNode(view) };
    }
    const namespace = namespaces[view.tag] ?? root.namespaceURI;
    return emptyElement(identity, doc.createElementNS(namespace, view.tag));
  }

  function patch(mounted: Mounted<A>, view: View<A>): void {
    if (typeof view === "string") {
      const { node } = mounted as MountedText;
      if (node.data !== view) node.data = view;
      return;
    }
    const element = mounted as MountedElement<A>;
    // Children first: an option without a value of its own has its text as value.
    patchChildren(element, view.children);
    patchAttrs(element, view.attrs);
    patchEvents(element, view.on);
  }

  function patchAttrs(
    mounted: MountedElement<A>,
    attrs: Element<A>["attrs"],
  ): void {
    for (const name of Object.keys({ ...mounted.attrs, ...attrs })) {
      writeAttr(mounted.node, name, attrs[name] ?? false);
    }
    mounted.attrs = attrs;
  }

  // One listener per node and event type. It looks the handler up when the event comes,
  // so it always uses the latest view.
  function patchEvents(
    mounted: MountedElement<A>,
    on: Element<A>["on"],
  ): void {
    mounted.on = on;
    for (const type of Object.keys(on)) {
      if (mounted.listening.has(type)) continue;
      mounted.listening.add(type);
      mounted.node.addEventListener(type, (event) => {
        const handler = mounted.on[type];
        const action = typeof handler === "function"
          ? handler(event as never)
          : handler;
        if (action) dispatch(action);
      });
    }
  }

  function patchChildren(
    parent: MountedElement<A>,
    views: readonly View<A>[],
  ): void {
    const unclaimed = Map.groupBy(parent.children, (child) => child.identity);
    const children = views.map((view) =>
      unclaimed.get(identityOf(view))?.shift() ?? create(view)
    );
    for (const child of [...unclaimed.values()].flat()) {
      parent.node.removeChild(child.node);
    }
    place(parent.node, children.map((child) => child.node));
    parent.children = children;
    views.forEach((view, i) => patch(children[i]!, view));
  }

  // Taking a node out of the document drops its focus, even to put it straight back. So
  // the child that holds the focus stays where it is, and the others move around it.
  function place(parent: HostElement, nodes: readonly HostNode[]): void {
    const active = doc.activeElement;
    let next: HostNode | null = null;
    for (const node of nodes.toReversed()) {
      const inPlace = parent.contains(node) && node.nextSibling === next;
      const focused = active !== null && node.contains(active);
      if (!inPlace && !focused) parent.insertBefore(node, next);
      next = node;
    }
  }
}

function identityOf(view: View<Tagged>): string {
  if (typeof view === "string") return "text";
  return view.key === undefined ? view.tag : `${view.tag} ${view.key}`;
}

// Compares with the node, not with the previous view: what the user typed is on the node
// only, and writing an equal value could move the cursor.
function writeAttr(
  node: HostElement,
  name: string,
  value: string | number | boolean,
): void {
  if (name === "value") {
    const field = node as HostElement & { value: string };
    if (field.value !== value) field.value = String(value);
    return;
  }
  const wanted = value === false ? null : value === true ? "" : String(value);
  if (node.getAttribute(name) === wanted) return;
  if (wanted === null) node.removeAttribute(name);
  else node.setAttribute(name, wanted);
}
