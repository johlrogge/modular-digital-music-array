// Copied from utsikt v0.31.0. Change it there, not here. To update, read UPDATING.md there.
// Makes a node tree match a view. Nodes are matched by tag and key, or by tag and order
// when there is no key. A matched node is kept, and moved if needed, never recreated.

import { type Frames, frames } from "./frame.js";
import { closed, keyed, type Opened, type Overlay, traits } from "./overlay.js";
import {
  type Autoscroll,
  type Element,
  type Focus,
  type FocusWhen,
  type Owned,
  type Paint,
  type Size,
  type Style,
  type SvgTags,
  type Tag,
  type Tagged,
  toggles,
  type View,
  type Viewport,
} from "./view.js";

/** The part of the DOM the reconciler uses. */
export interface HostNode {
  readonly nextSibling: HostNode | null;
  contains(other: HostNode | null): boolean;
}

export interface HostText extends HostNode {
  data: string;
}

export interface HostElement extends HostNode, HostTarget {
  readonly namespaceURI: string | null;
  getAttribute(name: string): string | null;
  setAttribute(name: string, value: string): void;
  removeAttribute(name: string): void;
  insertBefore(node: HostNode, before: HostNode | null): unknown;
  removeChild(node: HostNode): unknown;
  /** Custom properties, for the page's CSS. */
  readonly style: {
    getPropertyValue(name: string): string;
    setProperty(name: string, value: string): void;
    removeProperty(name: string): unknown;
  };
  /** Takes the focus, if the element can have it. */
  focus(options?: { preventScroll: boolean }): void;
  scrollIntoView(options: { block: "nearest" }): void;
  /** Selects a field's text; other elements have none. */
  select?(): void;
  /** Sends the pointer's next events to the element, until it is up. */
  setPointerCapture(pointerId: number): void;
  hasPointerCapture(pointerId: number): boolean;
  /** For `autoscroll`: where the element is, and how far it is scrolled. */
  getBoundingClientRect(): { readonly top: number; readonly bottom: number };
  scrollTop: number;
}

/** A canvas, whose backing size the renderer sets, for `paint`. */
export interface HostCanvas extends HostElement {
  width: number;
  height: number;
  getContext(kind: "2d"): CanvasRenderingContext2D | null;
}

/** What the renderer listens to: the document, and the window. */
export interface HostTarget {
  addEventListener(
    type: string,
    listener: (event: Event) => void,
    options?: Listening,
  ): void;
  removeEventListener(
    type: string,
    listener: (event: Event) => void,
    options?: Listening,
  ): void;
}

export type Listening = { readonly capture?: true; readonly passive?: true };

/**
 * The events whose default is a scroll, which a passive listener lets the browser start
 * at once. Their listener is passive unless the element owns the event.
 */
const scrollEvents: ReadonlySet<string> = new Set<Owned>(["wheel"]);

/**
 * For `watch.viewport` and `autoscroll`: the window's height, scroll and resize; for
 * `paint`, its device pixel ratio.
 */
export interface HostViewport extends HostTarget {
  readonly innerHeight: number;
  readonly scrollY: number;
  /** Device pixels per CSS pixel, read at every paint. */
  readonly devicePixelRatio: number;
  scrollTo(x: number, y: number): void;
}

/** Its listeners are for Esc and Tab in an overlay, and a click outside a menu. */
export interface HostDocument extends HostTarget {
  readonly activeElement: HostNode | null;
  createElementNS(namespace: string | null, tag: string): HostElement;
  createTextNode(data: string): HostText;
  /** For `outside`: the elements a modal makes inert. */
  getElementById(id: string): { inert: boolean } | null;
  /** Without them, the browser's ResizeObserver and IntersectionObserver. */
  readonly observers?: HostObservers;
  /** The clock of a renderer's own `frames`; without it, requestAnimationFrame. */
  frame?(callback: () => void): void;
  /** Without it, the browser's window. */
  readonly viewport?: HostViewport;
}

/** Makes the observers for `watch`, one of each per renderer, on first use. */
export interface HostObservers {
  resize(
    seen: (entries: readonly { target: object; contentRect: Size }[]) => void,
  ): HostObserver;
  intersect(
    seen: (
      entries: readonly { target: object; isIntersecting: boolean }[],
    ) => void,
  ): HostObserver;
}

export interface HostObserver {
  observe(node: HostNode): void;
  unobserve(node: HostNode): void;
}

const browserObservers: HostObservers = {
  resize: (seen) => new ResizeObserver(seen),
  intersect: (seen) => new IntersectionObserver(seen),
};

/** The namespace of each tag that doesn't have the root's. */
const namespaces:
  & Readonly<Record<keyof SvgTags, string>>
  & { readonly [T in Tag]?: string } = {
    svg: "http://www.w3.org/2000/svg",
    use: "http://www.w3.org/2000/svg",
    rect: "http://www.w3.org/2000/svg",
  };

type Mounted<A extends Tagged> = MountedElement<A> | MountedText;

/**
 * A place among the children of `parent`, between the child at `before` and the one at
 * `after`. A list of them, from the root down, tells where a removed node was.
 */
interface Place<A extends Tagged> {
  readonly parent: MountedElement<A>;
  readonly before: number;
  readonly after: number;
}

interface MountedText {
  readonly identity: string;
  readonly node: HostText;
}

interface MountedElement<A extends Tagged> {
  readonly identity: string;
  readonly node: HostElement;
  /** Its listener per event type, with the options it was added with. */
  readonly listening: Map<string, Listener>;
  attrs: Element<A>["attrs"];
  on: Element<A>["on"];
  overlay: Element<A>["overlay"];
  focus: Focus | undefined;
  capture: Element<A>["capture"];
  owns: Element<A>["owns"];
  watch: Element<A>["watch"];
  style: Style;
  children: readonly Mounted<A>[];
  /** The memo it was last drawn from, if it was drawn whole. */
  memo: Element<A>["memo"];
  /** A canvas's paint, its size once observed, the paint last done, and its result. */
  paint: Paint | undefined;
  size: Size | undefined;
  painted: Paint | undefined;
  memory: unknown;
}

/** An entry that an observer of the kind gives. */
type Entry<K extends keyof HostObservers> = Parameters<
  Parameters<HostObservers[K]>[0]
>[0][number];

type Open<A extends Tagged> = Opened<HostNode, MountedElement<A>>;

export interface Options {
  /** The ids of elements outside the root that are inert while a modal is open. */
  readonly outside?: readonly string[];
  /** The page's frame queue, for the app's `schedule` too; without it, its own. */
  readonly frames?: Frames;
}

/** Returns a function that makes the children of `root` match the views it is given. */
export function renderer<A extends Tagged>(
  root: HostElement,
  doc: HostDocument,
  dispatch: (action: A) => void,
  options: Options = {},
): (views: readonly View<A>[]) => void {
  const top = emptyElement("root", root);
  // The elements made inert, found when a modal opens; a missing one throws then.
  let shut: { inert: boolean }[] | null = null;
  function inert(on: boolean): void {
    if (on === (shut !== null)) return;
    const found = shut ??
      (options.outside ?? []).map((id) =>
        doc.getElementById(id) ?? missing(id)
      );
    for (const el of found) el.inert = on;
    shut = on ? found : null;
  }
  // Where the draw is, and where the node with the focus was if the draw removed it.
  let trail: Place<A>[] = [];
  let lost: Place<A>[] | null = null;
  // The open overlays, the top one last, and those that this draw opened.
  let stack: Open<A>[] = [];
  let opened: Open<A>[] = [];
  // The elements that ask for the focus in this draw, in document order.
  let asking: { node: HostElement; select: boolean }[] = [];
  // Every `when` token drawn, so that a row drawn again with an old one doesn't ask.
  // Until a first draw is done, nothing that it creates asks.
  const seen = new Set<FocusWhen["when"]>();
  let first = true;
  // Counts the draws, so that one that a blur started inside another can be told.
  let draws = 0;
  // The events that a node's own listener turned into an action.
  const handled = new WeakSet<Event>();
  // Whether this draw wrote, created, moved or removed a node: only then may the page's
  // layout have changed, and the watchers of the viewport are measured.
  let wrote = false;
  // A click outside the top menu closes it, judged when the click begins, so that a
  // page that stops the click can't keep the menu open. The close comes after the
  // action of the element of the page that hears the click, as a toggle needs, and at
  // once when there is none. With click actions nested, the innermost one's comes
  // before the close, and the others' after it: the inner one may stop the click.
  const outside = new WeakMap<Event, Open<A>>();
  const onClickBegins = (event: Event) => {
    const open = stack.at(-1);
    const menu = open?.mounted;
    const target = event.target as HostNode | null;
    if (!menu || !traits(menu.overlay)?.outside) return;
    if (menu.node.contains(target)) return;
    outside.set(event, open!);
    if (!heardOnTheWay(target)) closeOutside(event);
  };
  // Whether an element with a click action is on the way down to the target.
  function heardOnTheWay(target: HostNode | null): boolean {
    let at: Mounted<A> | undefined = top;
    while (at && "children" in at) {
      if (at !== top && at.on.click) return true;
      at = at.children.find((child) => child.node.contains(target));
    }
    return false;
  }
  function closeOutside(event: Event): void {
    const open = outside.get(event);
    outside.delete(event);
    const close = open?.mounted.overlay?.close;
    if (open === stack.at(-1) && close) dispatch(close);
  }
  // The document hears from this renderer only while an overlay is open, so a page
  // that is dropped, or drawn empty first, leaves nothing behind.
  const listen = toggled(() => doc, [
    ["keydown", onKeydown],
    ["click", onClickBegins, { capture: true }],
  ]);
  // The elements whose view has `resized` or `shown`, or a `paint`, each observed until
  // it is removed or the field goes away, so a page drawn empty leaves nothing observed.
  const observers = doc.observers ?? browserObservers;
  const resizing = watching("resize", [
    (m, { contentRect: { width, height } }) => {
      m.size = { width, height };
      paintCanvas(m);
    },
    (m, { contentRect: { width, height } }) =>
      m.watch?.resized?.({ width, height }) ?? null,
  ]);
  const showing = watching("intersect", [
    (m, entry) => entry.isIntersecting ? m.watch?.shown ?? null : null,
  ]);
  // Each entry is told to each of `tells`, in order, which may give an action. One that
  // throws keeps neither the others nor the other entries from being told: the first
  // error is thrown after the batch.
  function watching<K extends keyof HostObservers>(
    kind: K,
    tells:
      readonly ((m: MountedElement<A>, entry: Entry<K>) => A | null | void)[],
  ): (mounted: MountedElement<A>, on: boolean) => void {
    const nodes = new Map<object, MountedElement<A>>();
    let observer: HostObserver | null = null;
    // An entry may be for a node that an earlier entry's action has drawn away.
    const seen = (entries: readonly Entry<K>[]) => {
      const errors: unknown[] = [];
      for (const entry of entries) {
        for (const tell of tells) {
          const mounted = nodes.get(entry.target);
          try {
            const action = mounted && tell(mounted, entry);
            if (action) dispatch(action);
          } catch (error) {
            errors.push(error);
          }
        }
      }
      if (errors.length > 0) throw errors[0];
    };
    return (mounted, on) => {
      if (on === nodes.has(mounted.node)) return;
      observer ??= observers[kind](seen);
      if (on) nodes.set(mounted.node, mounted);
      else nodes.delete(mounted.node);
      observer[on ? "observe" : "unobserve"](mounted.node);
    };
  }
  function watch(
    mounted: MountedElement<A>,
    view: Element<A>["watch"],
    paint: Paint | undefined,
  ): void {
    mounted.watch = view;
    resizing(mounted, view?.resized !== undefined || paint !== undefined);
    showing(mounted, view?.shown !== undefined);
    viewed(mounted, view?.viewport !== undefined);
  }
  // A removed element is observed and scrolled no more.
  function forget(mounted: MountedElement<A>): void {
    watch(mounted, {}, undefined);
    autoscroll(mounted, undefined);
  }
  // While an element has `autoscroll`, the pointer's last position, captured or not,
  // and one frame loop; with none, the loop ends at its next frame.
  const scrolling = new Map<MountedElement<A>, Autoscroll<A>>();
  const queue = options.frames ?? frames(doc.frame?.bind(doc));
  const frame = queue.next;
  let pointerY: number | null = null;
  let requested = false;
  const onPointermove = (e: Event) =>
    void (pointerY = (e as PointerEvent).clientY);
  const track = toggled(() => doc, [["pointermove", onPointermove, {
    capture: true,
  }]]);
  function autoscroll(mounted: MountedElement<A>, view?: Autoscroll<A>): void {
    if (view) scrolling.set(mounted, view);
    else scrolling.delete(mounted);
  }
  function scrolls(): void {
    const on = scrolling.size > 0;
    if (!on) pointerY = null;
    track(on);
    if (on && !requested) {
      requested = true;
      frame(scrollFrame);
    }
  }
  // An action may draw away, or change, an element that comes later in the frame.
  // A page it scrolled is measured in the same frame, so the step is drawn before paint.
  function scrollFrame(): void {
    requested = false;
    let paged = false;
    for (const mounted of [...scrolling.keys()]) {
      const view = scrolling.get(mounted);
      if (!view || pointerY === null) continue;
      const scroller = scrollers[view.scrolls ?? "self"](mounted.node);
      const by = scrollBy(scroller, view.edge, pointerY);
      const action = by === 0 ? null : view.scrolled(by);
      if (by !== 0 && view.scrolls === "page") paged = true;
      if (action) dispatch(action);
    }
    if (paged) measure();
    scrolls();
  }
  // The elements whose view has `viewport`, all measured in the frame after a draw, a
  // scroll or a resize of the window, which is heard only while one watches.
  // The window is found when the first element watches, or a page autoscroll scrolls,
  // so that a host without one, such as deno, fails only then. The scroller an
  // autoscroll moves is the element's or the window's.
  const { window } = globalThis as { window?: HostViewport };
  const viewport = (field = "watch.viewport") =>
    doc.viewport ?? window ?? noViewport(field);
  type Scrolls = NonNullable<Autoscroll<A>["scrolls"]>;
  const scrollers: Record<Scrolls, (node: HostElement) => Scroller> = {
    self: (node) => {
      const { top, bottom } = node.getBoundingClientRect();
      const to = (y: number) => void (node.scrollTop = y);
      return { top, bottom, at: () => node.scrollTop, to };
    },
    page: () => {
      const page = viewport('autoscroll "page"');
      const to = (y: number) => page.scrollTo(0, y);
      return { top: 0, bottom: page.innerHeight, at: () => page.scrollY, to };
    },
  };
  // Each element with the place it was last told, so that it is told only a change:
  // a draw after its action measures the same, and tells nothing.
  // While one watches, the renderer also hears the queue's `changed`, which a draw that
  // wrote, of this renderer or another root on the queue, gives: one page, one layout.
  const viewing = new Map<MountedElement<A>, Viewport | null>();
  let due = false;
  const hear = toggled(() => viewport(), [
    ["scroll", tell, { passive: true }],
    ["resize", tell, { passive: true }],
  ]);
  const heed = subscribed(() => queue.onChanged(tell));
  function viewed(mounted: MountedElement<A>, on: boolean): void {
    if (on === viewing.has(mounted)) return;
    if (on) viewing.set(mounted, null);
    else viewing.delete(mounted);
    const watched = viewing.size > 0;
    hear(watched);
    heed(watched);
    if (on) tell();
  }
  function tell(): void {
    if (due || viewing.size === 0) return;
    due = true;
    frame(viewFrame);
  }
  // An action may draw away an element that comes later in the frame, or add one: the
  // map's iteration skips the one and tells the other in this frame.
  // A frame that a page autoscroll measured already measures nothing more.
  function viewFrame(): void {
    if (due) measure();
  }
  function measure(): void {
    due = false;
    for (const [mounted, last] of viewing) {
      const place = {
        top: -mounted.node.getBoundingClientRect().top,
        height: viewport().innerHeight,
      };
      if (last?.top === place.top && last.height === place.height) continue;
      viewing.set(mounted, place);
      const action = mounted.watch?.viewport?.(place);
      if (action) dispatch(action);
    }
  }
  // Setting the backing size resets the context and clears the canvas. The paint done
  // is unset until `draw` returns, so that one that throws is tried again.
  function paintCanvas(mounted: MountedElement<A>): void {
    const { paint, size } = mounted;
    if (!paint || !size) return;
    mounted.painted = undefined;
    const canvas = mounted.node as HostCanvas;
    const ratio = viewport("paint").devicePixelRatio;
    canvas.width = Math.round(size.width * ratio);
    canvas.height = Math.round(size.height * ratio);
    const g = canvas.getContext("2d") ?? noContext();
    g.scale(ratio, ratio);
    const last = mounted.memory as never;
    mounted.memory = paint.draw(g, paint.data as never, size, last);
    mounted.painted = paint;
  }
  // A paint changes no layout, so it is no write for the watchers of the viewport.
  function patchPaint(
    mounted: MountedElement<A>,
    paint: Paint | undefined,
  ): void {
    const last = mounted.painted;
    mounted.paint = paint;
    if (paint?.draw !== last?.draw || paint?.data !== last?.data) {
      paintCanvas(mounted);
    }
  }
  // The elements whose event gave an action, such as a field the user typed in. The
  // next draw gives each the attributes it was last drawn with, so that a row that
  // `memo` skips, or the same views drawn again, still shows the state.
  const acted = new Set<MountedElement<A>>();
  function restore(): void {
    for (const { node, attrs } of acted) {
      for (const name of Object.keys(attrs)) {
        if (writeAttr(node, name, attrs[name])) wrote = true;
      }
    }
    acted.clear();
  }
  // The views of the last draw that was done, which the same views skip, as `memo` does.
  let done: readonly View<A>[] | null = null;
  return (views) => {
    wrote = false;
    if (views === done) {
      restore();
      if (wrote) queue.changed();
      return;
    }
    done = null;
    const draw = ++draws;
    trail = [];
    lost = null;
    opened = [];
    asking = [];
    patchChildren(top, views);
    restore();
    first = false;
    const { kept, dropped } = closed(
      stack,
      (e) => root.contains(e.mounted.node) && e.mounted.overlay !== undefined,
    );
    stack = kept;
    listen(stack.length > 0);
    scrolls();
    if (wrote) queue.changed();
    moveFocus(draw, dropped);
    // After the focus, so that a missing id leaves the modal with it.
    inert(trapping() !== undefined);
    // A blur during the focus may have drawn newer views.
    if (draws === draw) done = views;
  };

  // One move of the focus per draw, since each move gives the element it leaves a blur,
  // and a blur may draw again: read all first, and then move it once.
  function moveFocus(draw: number, dropped: readonly Open<A>[]): void {
    const asked = asking.findLast(({ node }) => !behind(node));
    const last = opened.at(-1);
    const restore = lost && !root.contains(doc.activeElement) ? lost : null;
    lost = null;
    // A blur that drew again has put the focus where the newer draw wants it.
    const newer = () => draws !== draw;
    if (asked && (focusAsked(asked) || newer())) return;
    if (last && (focusFirst(last.mounted) || newer())) return;
    if (restore && !dropped.toReversed().some(focusOpener)) refocus(restore);
  }

  function focusAsked(
    { node, select }: { node: HostElement; select: boolean },
  ): boolean {
    if (!root.contains(node) || !focusOn(node)) return false;
    node.scrollIntoView({ block: "nearest" });
    tell();
    if (select) node.select?.();
    return true;
  }

  function focusOpener({ opener }: Open<A>): boolean {
    return opener !== null && root.contains(opener) &&
      focusOn(opener as HostElement);
  }

  // The focus that the renderer moves on its own doesn't scroll: the user stays where
  // they are, and an overlay is drawn where it shows. Tab inside a modal scrolls, as Tab does.
  function focusOn(node: HostElement): boolean {
    node.focus({ preventScroll: true });
    return doc.activeElement === node;
  }

  function onKeydown(event: Event): void {
    const top = stack.at(-1)?.mounted.overlay;
    if (!top || handled.has(event)) return;
    const overlays = stack.flatMap((e) => e.mounted.overlay ?? []);
    const key = keyed(event as KeyboardEvent, overlays);
    if (key?.type === "close") dispatch(top.close);
    const modal = trapping();
    if (key?.type !== "tab" || !modal) return;
    event.preventDefault();
    const order = elements(modal);
    const at = order.findIndex((m) => m.node === doc.activeElement);
    if (at < 0) return void focusFirst(modal);
    for (let step = 1; step <= order.length; step++) {
      const next = order[(at + key.by * step + order.length) % order.length]!;
      // As in a browser, Tab passes by what only a script may focus.
      if (next.node.getAttribute("tabindex") === "-1") continue;
      next.node.focus();
      if (doc.activeElement !== order[at]!.node) return;
    }
  }

  // While a modal is open, the page behind it gives no actions and Tab stays inside it,
  // even with a menu or a gesture on top.
  function trapping(): MountedElement<A> | undefined {
    return stack.findLast((e) => traits(e.mounted.overlay)?.traps)?.mounted;
  }

  function behind(node: HostNode): boolean {
    const modal = trapping();
    return modal !== undefined && !modal.node.contains(node);
  }

  // The browser would put the focus on the body. Instead it goes to the nearest element
  // that can have it: after the place, then before it, and then the same one level up.
  function refocus(places: readonly Place<A>[]): void {
    for (const { parent, before, after } of places.toReversed()) {
      const near = [
        ...parent.children.slice(after),
        ...parent.children.slice(0, before + 1).toReversed(),
      ];
      if (near.some(focusFirst)) return;
    }
  }

  // What is inside comes first: a menu that can have the focus itself, with
  // tabindex -1, has it only when nothing in it can.
  // The first element in the Tab order, in document order, as Tab would reach it. Only
  // when there is none, one that only a script may focus (tabindex -1), what is inside
  // first: a menu with nothing enabled, not a row's own hidden button.
  function focusFirst(mounted: Mounted<A>): boolean {
    return focusIn(mounted, "tab") || focusIn(mounted, "script");
  }

  function focusIn(mounted: Mounted<A>, order: "tab" | "script"): boolean {
    if (!("children" in mounted)) return false;
    const { node } = mounted;
    const tabbable = node.getAttribute("tabindex") !== "-1";
    if (order === "tab" && tabbable && focusOn(node)) return true;
    if (mounted.children.some((child) => focusIn(child, order))) return true;
    return order === "script" && !tabbable && focusOn(node);
  }

  function emptyElement(
    identity: string,
    node: HostElement,
  ): MountedElement<A> {
    return {
      identity,
      node,
      listening: new Map(),
      attrs: {},
      on: {},
      overlay: undefined,
      focus: undefined,
      capture: undefined,
      owns: undefined,
      watch: undefined,
      style: {},
      children: [],
      memo: undefined,
      paint: undefined,
      size: undefined,
      painted: undefined,
      memory: undefined,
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

  function patch(mounted: Mounted<A>, view: View<A>, created: boolean): void {
    if (typeof view === "string") {
      const { node } = mounted as MountedText;
      if (node.data === view) return;
      node.data = view;
      return void (wrote = true);
    }
    const element = mounted as MountedElement<A>;
    const { memo } = view;
    const last = element.memo;
    // Unset until the draw is done, so that a draw that throws is not skipped next time.
    element.memo = undefined;
    if (memo) {
      if (memo.template !== last?.template || memo.data !== last.data) {
        const drawn = memo.template(memo.data as never);
        if (drawn.tag !== view.tag) {
          throw new Error(`memo: ${drawn.tag} for ${view.tag}`);
        }
        patch(element, drawn, created);
      }
      return void (element.memo = memo);
    }
    // An overlay opens before those inside it, which are above it on the stack.
    if (view.overlay && !element.overlay) open(element, view.overlay);
    element.overlay = view.overlay;
    // Before the children, so in document order. A new element asks with `on-create`,
    // or with a `when` never drawn before; a kept one when its `when` changed.
    const when = whenOf(view.focus);
    const fresh = when !== undefined && !seen.has(when);
    if (when !== undefined) seen.add(when);
    const asks = created
      ? typeof view.focus === "string" || (fresh && !first)
      : when !== undefined && when !== whenOf(element.focus);
    const select = view.focus === "select-on-create";
    if (asks) asking.push({ node: element.node, select });
    element.focus = view.focus;
    // Children first: an option without a value of its own has its text as value, and a
    // select's choice is among its options.
    patchChildren(element, view.children);
    patchAttrs(element, { ...view.attrs, ...choice(view, element) });
    patchStyle(element, view.style);
    patchEvents(element, view.on, view.owns);
    element.capture = view.capture;
    element.owns = view.owns;
    patchPaint(element, view.paint);
    watch(element, view.watch, view.paint);
    autoscroll(element, view.autoscroll);
  }

  function open(mounted: MountedElement<A>, overlay: Overlay<A>): void {
    const creates = traits(overlay)?.creates;
    const entry = { mounted, opener: creates ? doc.activeElement : null };
    stack.push(entry);
    if (creates) opened.push(entry);
  }

  function patchAttrs(
    mounted: MountedElement<A>,
    attrs: Element<A>["attrs"],
  ): void {
    // Until every write is done, the record holds both: if one throws, the next draw
    // still knows of all the attributes the node may have.
    mounted.attrs = { ...mounted.attrs, ...attrs };
    for (const name of Object.keys(mounted.attrs)) {
      if (writeAttr(mounted.node, name, attrs[name])) wrote = true;
    }
    mounted.attrs = attrs;
  }

  // As with attributes: until every write is done, the record holds both.
  function patchStyle(mounted: MountedElement<A>, style: Style): void {
    mounted.style = { ...mounted.style, ...style };
    const { style: node } = mounted.node;
    for (const name of Object.keys(mounted.style) as (keyof Style)[]) {
      // The type stops a literal with other properties, but not one in a variable.
      if (!name.startsWith("--")) {
        throw new Error(`style: ${name} is not a custom property`);
      }
      // A browser trims a value, and leaves the old one for a value it can't parse.
      const wanted = style[name]?.trim() ?? "";
      if (node.getPropertyValue(name) === wanted) continue;
      node.setProperty(name, wanted);
      wrote = true;
      if (node.getPropertyValue(name) !== wanted) {
        throw new Error(`style: the browser refused ${name}: ${wanted}`);
      }
    }
    mounted.style = style;
  }

  // One listener per node and event type. It looks the handler up when the event comes,
  // so it always uses the latest view. A browser decides when a listener is added
  // whether it may stop a scroll, so a scrolling event's is passive unless owned, and
  // added again when that changes, even while the view gives no handler for it.
  function patchEvents(
    mounted: MountedElement<A>,
    on: Element<A>["on"],
    owns: Element<A>["owns"],
  ): void {
    mounted.on = on;
    const { node, listening } = mounted;
    for (const type of new Set([...Object.keys(on), ...listening.keys()])) {
      const passive = scrollEvents.has(type) && !owns?.includes(type as Owned);
      const options: Listening = passive ? { passive } : {};
      const last = listening.get(type);
      if (last && last[2]?.passive === options.passive) continue;
      const listener = last?.[1] ?? heard(mounted, type);
      if (last) node.removeEventListener(...last);
      listening.set(type, [type, listener, options]);
      node.addEventListener(type, listener, options);
    }
  }

  function heard(mounted: MountedElement<A>, type: string) {
    return (event: Event) => {
      // A form submits by its action alone, even when it is ignored.
      if (type === "submit") event.preventDefault();
      const handler = behind(mounted.node) ? undefined : mounted.on[type];
      const action = typeof handler === "function"
        ? handler(event as never)
        : handler;
      try {
        if (action) claim(mounted, type, event);
      } finally {
        if (action) {
          handled.add(event);
          acted.add(mounted);
          dispatch(action);
        }
        closeOutside(event);
      }
    };
  }

  // What the element owns, it takes from the browser before the action: the pointer, on
  // the first press or move that acts, so that the gesture follows it outside the node
  // even when the action takes the node away, and the key or click, whose default is
  // stopped.
  function claim(mounted: MountedElement<A>, type: string, event: Event): void {
    const { node, capture } = mounted;
    const { pointerId, buttons } = event as PointerEvent;
    // A hovering pointer, pressing nothing, is not captured.
    const gesture = type === "pointerdown" || type === "pointermove";
    const pressed = gesture && buttons !== 0;
    if (pressed && capture && !node.hasPointerCapture(pointerId)) {
      node.setPointerCapture(pointerId);
    }
    if (mounted.owns?.includes(type as Owned)) event.preventDefault();
  }

  function patchChildren(
    parent: MountedElement<A>,
    views: readonly View<A>[],
  ): void {
    const unclaimed = Map.groupBy(parent.children, (child) => child.identity);
    const found = views.map((view) => unclaimed.get(identityOf(view))?.shift());
    const children = found.map((child, i) => child ?? create(views[i]!));
    for (const child of [...unclaimed.values()].flat()) {
      if (child.node.contains(doc.activeElement)) {
        const at = parent.children.indexOf(child);
        lost = [...trail, { parent, before: at - 1, after: at }];
      }
      parent.node.removeChild(child.node);
      wrote = true;
      if ("children" in child) elements(child).forEach(forget);
    }
    place(parent.node, children.map((child) => child.node));
    parent.children = children;
    views.forEach((view, i) => {
      trail.push({ parent, before: i - 1, after: i + 1 });
      patch(children[i]!, view, found[i] === undefined);
      trail.pop();
    });
  }

  // Taking a node out of the document drops its focus, even to put it straight back. So
  // the child that holds the focus stays where it is, and the others move around it.
  function place(parent: HostElement, nodes: readonly HostNode[]): void {
    const active = doc.activeElement;
    let next: HostNode | null = null;
    for (const node of nodes.toReversed()) {
      const inPlace = parent.contains(node) && node.nextSibling === next;
      const focused = active !== null && node.contains(active);
      if (!inPlace && !focused) {
        parent.insertBefore(node, next);
        wrote = true;
      }
      next = node;
    }
  }
}

/** What `autoscroll` scrolls: its edges on screen, how far it is scrolled, and how. */
interface Scroller {
  readonly top: number;
  readonly bottom: number;
  at(): number;
  to(y: number): void;
}

/**
 * Scrolls by up to 20px, linearly more the nearer the pointer is to the top or bottom
 * edge, as far as the browser lets it, and returns how far.
 */
function scrollBy(scroller: Scroller, edge: number, y: number): number {
  const { top, bottom } = scroller;
  const step = (gap: number) =>
    gap < edge ? Math.ceil(20 * Math.min(1, (edge - gap) / edge)) : 0;
  const from = scroller.at();
  scroller.to(from + step(bottom - y) - step(y - top));
  return scroller.at() - from;
}

function noViewport(field: string): never {
  throw new Error(`${field}: no window, and the document gives no viewport`);
}

function noContext(): never {
  throw new Error("paint: no 2d context");
}

function missing(id: string): never {
  throw new Error(`outside: no element with id "${id}"`);
}

type Listener = readonly [
  type: string,
  listener: (event: Event) => void,
  options?: Listening,
];

/** Adds the listeners when turned on, and removes them when turned off. */
function toggled(
  target: () => HostTarget,
  listeners: readonly Listener[],
): (on: boolean) => void {
  return subscribed(() => {
    const at = target();
    const change = (to: "addEventListener" | "removeEventListener") => {
      for (const [type, l, options] of listeners) at[to](type, l, options);
    };
    change("addEventListener");
    return () => change("removeEventListener");
  });
}

/** Subscribes when turned on, and calls what that returned when turned off. */
function subscribed(subscribe: () => () => void): (on: boolean) => void {
  let off: (() => void) | null = null;
  return (on) => {
    if (on === (off !== null)) return;
    if (off) {
      off();
      off = null;
    } else off = subscribe();
  };
}

// An overlay of a kind that creates its node is not the plain element it replaces.
function identityOf(view: View<Tagged>): string {
  if (typeof view === "string") return "text";
  const { overlay } = view;
  const tag = overlay && traits(overlay)?.creates
    ? `${view.tag}!${overlay.kind}`
    : view.tag;
  return view.key === undefined ? tag : `${tag} ${view.key}`;
}

function whenOf(focus: Focus | undefined): FocusWhen["when"] | undefined {
  return typeof focus === "object" ? focus.when : undefined;
}

// A select's choice is drawn as its value: the option marked `selected`, or else the
// first, as a browser chooses. As an attribute, it is set back after a refused change.
function choice<A extends Tagged>(
  view: Element<A>,
  select: MountedElement<A>,
): Element<A>["attrs"] {
  if (view.tag !== "select") return {};
  // The children are drawn from the views in order, so the views tell which are options.
  const options = select.children.filter((_, i) => {
    const child = view.children[i]!;
    return typeof child !== "string" && child.tag === "option";
  }) as MountedElement<A>[];
  const chosen = options.findLast((option) =>
    option.attrs.selected === "selected"
  );
  return { value: (chosen ?? options[0])?.attrs.value ?? "" };
}

/** The element and every element below it, in document order. */
function elements<A extends Tagged>(
  mounted: MountedElement<A>,
): MountedElement<A>[] {
  return [
    mounted,
    ...mounted.children.flatMap((child) =>
      "children" in child ? elements(child) : []
    ),
  ];
}

// Compares with the node, not with the previous view: what the user typed is on the node
// only, and writing an equal value could move the cursor. Tells whether it wrote.
function writeAttr(
  node: HostElement,
  name: string,
  value: string | number | undefined,
): boolean {
  // A value left out is cleared, the one value a file field takes.
  if (name === "value") {
    const field = node as HostElement & { value: string };
    const wanted = String(value ?? "");
    if (field.value === wanted) return false;
    field.value = wanted;
    return true;
  }
  const wanted = value === undefined || isOff(name, value)
    ? null
    : String(value);
  if (node.getAttribute(name) === wanted) return false;
  if (wanted === null) node.removeAttribute(name);
  else node.setAttribute(name, wanted);
  return true;
}

function isOff(name: string, value: string | number): boolean {
  return Object.hasOwn(toggles, name) &&
    toggles[name as keyof typeof toggles] === value;
}
