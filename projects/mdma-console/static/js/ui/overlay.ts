// Copied from utsikt v0.10.0. Change it there, not here. To update, read UPDATING.md there.
// Menus and dialogs, as state: the page's view marks an element as an overlay, and says
// which action closes it. The renderer keeps the open ones in a stack, in the order they
// were opened. Esc closes the top one, Tab stays inside a modal, a click outside a menu
// closes it, and the focus goes back to the element that opened it.

import type { Tagged } from "./view.js";

/** What an element is on top of the page, and the action that closes it. */
export type Overlay<A extends Tagged> =
  | { readonly kind: "modal"; readonly close: A }
  | { readonly kind: "menu"; readonly close: A };

/** An open overlay: its node, and the node that had the focus when it opened. */
export interface Opened<N, M> {
  readonly mounted: M;
  readonly opener: N | null;
}

/** The stack split into the overlays still open and those that closed, both in order. */
export function closed<T>(
  stack: readonly T[],
  open: (entry: T) => boolean,
): { readonly kept: T[]; readonly dropped: T[] } {
  return {
    kept: stack.filter(open),
    dropped: stack.filter((entry) => !open(entry)),
  };
}

/** What a key does to the top overlay: close it, move the focus by one, or nothing. */
export type Keyed = { type: "close" } | { type: "tab"; by: 1 | -1 } | null;

export function keyed(
  event: { readonly key: string; readonly shiftKey: boolean },
  top: Overlay<Tagged> | undefined,
): Keyed {
  if (top === undefined) return null;
  if (event.key === "Escape") return { type: "close" };
  if (event.key === "Tab" && top.kind === "modal") {
    return { type: "tab", by: event.shiftKey ? -1 : 1 };
  }
  return null;
}
