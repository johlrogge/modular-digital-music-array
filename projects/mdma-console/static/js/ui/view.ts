// Copied from utsikt v0.31.0. Change it there, not here. To update, read UPDATING.md there.
// Views as data. A view is a tree of plain objects and strings; reconcile.ts turns it
// into nodes. An event names an action, or a pure function from the event to an action.

import type { Overlay } from "./overlay.js";

export interface Tagged {
  readonly type: string;
}

type Key = string | number;
type Value = string | number;

/**
 * The attributes that are on or off, each with the word that means off. The word that
 * means on is the attribute's own name, as in `disabled: "disabled"`. Read by
 * reconcile.ts; a page writes the words, never this table.
 */
export const toggles = {
  disabled: "enabled",
  readonly: "editable",
  required: "optional",
  multiple: "single",
  open: "closed",
  selected: "unselected",
} as const;

type Toggle<N extends keyof typeof toggles> = N | (typeof toggles)[N];

/** What an event does. A function that returns null ignores the event. */
export type Handler<A extends Tagged, Ev> = A | ((event: Ev) => A | null);

export interface Element<A extends Tagged, T extends Tag = Tag> {
  readonly tag: T;
  readonly key: Key | undefined;
  readonly attrs: Readonly<Record<string, Value>>;
  readonly on: Readonly<Record<string, Handler<A, never>>>;
  readonly overlay: Overlay<A> | undefined;
  readonly focus: Focus | undefined;
  readonly capture: Capture | undefined;
  readonly owns: readonly Owned[] | undefined;
  readonly watch: Watch<A> | undefined;
  readonly autoscroll: Autoscroll<A> | undefined;
  readonly paint: Paint | undefined;
  readonly style: Style;
  readonly children: readonly View<A>[];
  /** Drawn by `template(data)`, and skipped while both are the same as last time. */
  readonly memo?: {
    readonly template: (data: never) => Element<A>;
    readonly data: unknown;
  };
}

export type View<A extends Tagged> = Element<A> | string;

/** The tags in use, with the attributes and events each one takes. */
interface Tags extends SvgTags {
  /**
   * With tabindex -1, a menu with nothing enabled in it can still have the focus. As a
   * separator that moves, such as a column resizer, it tells where it is.
   */
  div: {
    attrs: Row["attrs"] & {
      "aria-orientation"?: "vertical" | "horizontal";
      "aria-valuenow"?: number;
      "aria-valuemin"?: number;
      "aria-valuemax"?: number;
    };
    events: Row["events"] | "wheel";
  };
  header: Plain;
  section: { attrs: { tabindex?: "-1" }; events: never };
  article: Plain;
  h1: Plain;
  h2: Plain;
  h3: Plain;
  h4: Plain;
  h5: Plain;
  h6: Plain;
  p: Plain;
  span: Pointing;
  b: Plain;
  small: Plain;
  em: Plain;
  /** Text in another voice, such as a term or a title. */
  i: Plain;
  strong: Plain;
  code: Plain;
  kbd: Plain;
  pre: Plain;
  blockquote: Plain;
  hr: Plain;
  /** A list that scrolls, such as a long one drawn in part, tells it with `scroll`. */
  ul: { attrs: unknown; events: Pointer | "scroll" };
  ol: Pointing;
  /** Where the row is in the whole list, when not all of it is drawn. */
  li: {
    attrs: Row["attrs"] & { "aria-setsize"?: number; "aria-posinset"?: number };
    events: Row["events"];
  };
  dl: Plain;
  dt: Plain;
  dd: Plain;
  /** The browser opens and closes it, and tells with `toggle`. */
  details: { attrs: { open: Toggle<"open"> }; events: "toggle" };
  summary: Plain;
  label: { attrs: { for: string }; events: never };
  /** With `rel` and `referrerpolicy`, a link to another site tells it nothing. */
  a: {
    attrs: {
      href: string;
      target?: "_blank";
      rel?: "noopener noreferrer";
      referrerpolicy?: "no-referrer";
      "aria-current"?: AriaCurrent;
    };
    events: never;
  };
  img: {
    attrs: { src: string; alt: string; loading?: "lazy" };
    /** A cover that fails to load can be dropped from the state. */
    events: "error";
  };
  /** Its default, loading a page, never happens: the `submit` action is all it does. */
  form: { attrs: { on: { submit: unknown } }; events: "submit" };
  /** A text field, or a file field, which has no value: clear its choice with a new key. */
  input: {
    attrs: TextInput | FileInput;
    events: "input" | "keydown" | "change" | "blur";
  };
  datalist: Plain;
  /** Its choice is the state's: the option marked `selected`, or else the first. */
  select: {
    attrs: { name?: string; disabled?: Toggle<"disabled"> };
    events: "change";
  };
  option: {
    attrs: { value: string; selected?: Toggle<"selected"> };
    events: never;
  };
  textarea: {
    attrs: {
      name: string;
      value: string;
      rows?: number;
      readonly?: Toggle<"readonly">;
      placeholder?: string;
    };
    events: "input" | "keydown" | "blur";
  };
  /** The page draws it, with `paint`; the renderer owns its `width` and `height`. */
  canvas: { attrs: { paint: Paint }; events: Pointer | "click" | "wheel" };
  button: {
    attrs: {
      type: "button" | "submit";
      disabled?: Toggle<"disabled">;
      "aria-pressed"?: AriaState;
      /** Whether the field or panel that the button opens is open. */
      "aria-expanded"?: AriaState;
      "aria-disabled"?: AriaState;
      "aria-current"?: AriaCurrent;
      /** Out of the Tab order, as a button inside a row that is a focus unit. */
      tabindex?: "-1";
    };
    events: "click" | Pointer;
  };
}

/** The tags in use that are SVG, for icons. */
export interface SvgTags {
  svg: { attrs: { viewBox?: string }; events: never };
  /** A rectangle, in the units of the `viewBox`. */
  rect: {
    attrs: {
      x: string;
      y: string;
      width: string;
      height: string;
      fill?: string;
    };
    events: never;
  };
  /** Draws the symbol that `href` points to. */
  use: { attrs: { href: string }; events: never };
}

interface TextInput {
  type?: "text" | "password" | "search";
  name: string;
  value: string;
  /** The id of a datalist with suggestions. */
  list?: string;
  autocomplete?: "off" | "username" | "current-password" | "new-password";
  readonly?: Toggle<"readonly">;
  disabled?: Toggle<"disabled">;
  required?: Toggle<"required">;
  pattern?: string;
  placeholder?: string;
  inputmode?: "decimal" | "numeric";
  maxlength?: number;
  /** HTML's own words, since a missing `spellcheck` means on. */
  spellcheck?: `${boolean}`;
}

/** Browsers throw on writing a file field's value, so it has none. */
interface FileInput {
  type: "file";
  name: string;
  accept?: string;
  multiple?: Toggle<"multiple">;
  disabled?: Toggle<"disabled">;
  required?: Toggle<"required">;
}

/**
 * An element that can be a focus unit, as a track row: in the Tab order with
 * tabindex 0, or focusable by script only with -1, such as a menu with nothing enabled.
 */
interface Row {
  attrs: { tabindex?: "0" | "-1" };
  events: "click" | "keydown" | "focusin" | Pointer;
}

/** The events of a pointer, for a gesture such as a swipe or a drag. */
type Pointer =
  | "pointerdown"
  | "pointermove"
  | "pointerup"
  | "pointercancel"
  | "lostpointercapture";

/** A tag that hears a gesture, such as a list hearing a swipe's press and end. */
interface Pointing {
  attrs: unknown;
  events: Pointer;
}

interface Plain {
  attrs: unknown;
  events: never;
}

/** HTML's own words for an aria state, which must be written out when false. */
type AriaState = `${boolean}`;

/** Left out, it is absent, which is what `false` means in ARIA. */
type AriaCurrent = "page" | "location" | "true";

interface CommonAttrs {
  /** Identity among siblings: the node follows its key when the order changes. */
  key?: Key;
  id?: string;
  class?: string;
  role?:
    | "alert"
    | "status"
    | "group"
    | "list"
    | "listitem"
    | "dialog"
    | "alertdialog"
    | "menu"
    | "menuitem"
    | "button"
    | "separator"
    | "img";
  "aria-modal"?: "true";
  /** What a press opens. */
  "aria-haspopup"?: "menu" | "dialog";
  /** The keys that act on the element, as "Delete" or "Control+Enter". */
  "aria-keyshortcuts"?: string;
  title?: string;
  "aria-label"?: string;
  "aria-labelledby"?: string;
  "aria-describedby"?: string;
  "aria-busy"?: AriaState;
  /** For what only adorns, such as a generated cover. */
  "aria-hidden"?: "true";
  style?: Style | undefined;
  [data: `data-${string}`]: string;
}

/**
 * Values for the page's CSS to read, as custom properties only: the look stays in the
 * CSS, and the view gives no colour, size or layout of its own.
 */
export type Style = { readonly [name: `--${string}`]: string };

export type Tag = keyof Tags;

/**
 * An element that takes the focus when a draw creates it, and its text selected too, or
 * `{ when }` when a draw that keeps it finds the token changed, or one that creates it
 * has a token never drawn before; not on the first draw. The renderer keeps every token
 * it has drawn. Otherwise the focus stays where it is. It is scrolled to the nearest edge.
 */
export type Focus = "on-create" | "select-on-create" | FocusWhen;

/** A token from the state: a count that every ask of the page counts up. */
export interface FocusWhen {
  readonly when: Key;
}

/** The size of an element's content box, in CSS pixels. */
export interface Size {
  readonly width: number;
  readonly height: number;
}

/**
 * How a canvas is drawn: `draw(g, data, size, last)`, in CSS pixels on a cleared canvas,
 * when the canvas gets a size, when it changes size, and in a draw whose `draw` or
 * `data` is not the same reference as in the last one, as with `memo`.
 */
export interface Paint {
  readonly draw: (
    g: CanvasRenderingContext2D,
    data: never,
    size: Size,
    last: never,
  ) => unknown;
  readonly data: unknown;
}

/**
 * A canvas's `paint`. `last` is what `draw` returned the last time for this node, such
 * as a cache, and `undefined` the first time and for a new node.
 */
export function paint<D, M = undefined>(
  draw: (
    g: CanvasRenderingContext2D,
    data: D,
    size: Size,
    last: M | undefined,
  ) => M | void,
  data: D,
): Paint {
  return { draw, data };
}

/** What the renderer tells, as actions, of an element's size and whether it is seen. */
export interface Watch<A extends Tagged> {
  /** When it is first observed, and whenever its size changes. */
  readonly resized?: (size: Size) => A | null;
  /**
   * When it comes into view, not when it leaves; when first observed if in view. A
   * new node, as for a new key, or `shown` dropped and put back, is observed anew.
   */
  readonly shown?: A;
  /**
   * In the frame after a draw, a scroll or a resize, when its top or height changed. An
   * element that starts watching, as a new node or with `viewport` put back, is told in
   * the next frame whatever its values.
   */
  readonly viewport?: (seen: Viewport) => A | null;
}

/** Where the window's viewport is, for an element in a page that scrolls, in px. */
export interface Viewport {
  /** How far the viewport's top is below the element's top: `-rect.top`. */
  readonly top: number;
  /** The viewport's height. */
  readonly height: number;
}

/**
 * A scrolling element, such as a list during a drag, that scrolls itself each frame
 * while the pointer is within `edge` px of its top or bottom, faster the nearer. With
 * `scrolls: "page"`, the window's top and bottom, and the page scrolls.
 */
export interface Autoscroll<A extends Tagged> {
  readonly edge: number;
  readonly scrolls?: "self" | "page";
  /** How far it scrolled in a frame, in px, up when negative; never 0. */
  readonly scrolled: (by: number) => A | null;
}

/** The tags that can take the focus when created, and those that can take it on `when`. */
type Focusable = "input" | "textarea" | "button";
type Rows = "div" | "li";

/**
 * The first `pointerdown` or `pointermove` that gives an action captures the pointer
 * on the element, so that its moves come to it even outside it, until the pointer is
 * up. One that gives `null`, or a move that presses nothing, leaves the pointer where it
 * is.
 */
export type Capture = "pointer";

/** The tags that give the event `E`, read from the table of tags. */
type Giving<E extends string> = {
  [T in Tag]: E extends Tags[T]["events"] ? T : never;
}[Tag];

/** The tags that can capture the pointer. */
type Capturing = Giving<"pointerdown">;

/**
 * The events an element can own. An owned one whose handler gives an action stops its
 * default, such as Space or a wheel scrolling the page, or a link following; one that
 * gives `null` leaves it. The event still bubbles.
 */
export type Owned = "keydown" | "click" | "wheel";

/** The tags that can be an overlay, a row such as the one being dragged among them. */
type Overlaid = "div" | "section" | "li";

type NodeOf =
  & HTMLElementTagNameMap
  & Pick<SVGElementTagNameMap, keyof SvgTags>;

export type EventOn<T extends Tag, E extends Tags[T]["events"]> =
  & HTMLElementEventMap[E]
  & { readonly currentTarget: NodeOf[T] };

export type Attrs<T extends Tag, A extends Tagged> =
  & CommonAttrs
  & Tags[T]["attrs"]
  & {
    /** A tag that gives no events takes no `on`: an empty map would take any key. */
    on?:
      | ([Tags[T]["events"]] extends [never] ? never : {
        [E in Tags[T]["events"]]?: Handler<A, EventOn<T, E>>;
      })
      | undefined;
    /** Puts the element on top of the page, until the view leaves it out. */
    overlay?: (T extends Overlaid ? Overlay<A> : never) | undefined;
    focus?:
      | (T extends Focusable ? Focus : T extends Rows ? FocusWhen : never)
      | undefined;
    capture?: (T extends Capturing ? Capture : never) | undefined;
    /** Of the events the tag gives, the ones it owns. */
    owns?:
      | ([Owned & Tags[T]["events"]] extends [never] ? never
        : readonly (Owned & Tags[T]["events"])[])
      | undefined;
    watch?: Watch<A> | undefined;
    autoscroll?: Autoscroll<A> | undefined;
    paint?: (T extends "canvas" ? Paint : never) | undefined;
  };

type Child<A extends Tagged> = View<A> | readonly View<A>[] | null;

export type H<A extends Tagged> = <T extends Tag>(
  tag: T,
  attrs: Attrs<T, A>,
  ...children: Child<A>[]
) => Element<A, T>;

/** `h` for views whose events give actions of type `A`. */
export function viewsOf<A extends Tagged>(): H<A> {
  return (
    tag,
    {
      key,
      on,
      overlay,
      focus,
      capture,
      owns,
      watch,
      autoscroll,
      paint,
      style,
      ...attrs
    },
    ...children
  ) => ({
    tag,
    key,
    attrs: attrs as Element<A>["attrs"],
    on: (on ?? {}) as Element<A>["on"],
    overlay: overlay as Overlay<A> | undefined,
    focus: focus as Focus | undefined,
    capture: capture as Capture | undefined,
    owns: owns as readonly Owned[] | undefined,
    watch,
    autoscroll,
    paint,
    style: style ?? {},
    children: children.flat().filter((child) => child !== null),
  });
}

/**
 * An element that `template(data)` draws, matched as a plain one with its tag and key.
 * While `template` and `data` are the same references as at the last draw, the draw
 * skips it and all below it. An inline closure is new each time, so it never skips.
 */
export function memo<A extends Tagged, T extends Tag, D>(
  tag: T,
  key: Key,
  template: (data: D) => Element<A, NoInfer<T>>,
  data: D,
): Element<A, T> {
  return {
    ...viewsOf<A>()(tag, { key } as Attrs<T, A>),
    memo: { template, data } as NonNullable<Element<A>["memo"]>,
  };
}
