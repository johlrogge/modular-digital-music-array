// Copied from utsikt v0.11.0. Change it there, not here. To update, read UPDATING.md there.
// Keyboard shortcuts, the same on every page. A shortcut is a key with the modifiers that
// must be held, such as "Mod+Enter". `Mod` is Ctrl or Cmd, either one on every system, so a
// shortcut works on a Mac without the page knowing what it runs on.

import type { Tagged } from "./view.js";

type Modifier = "Mod" | "Alt" | "Shift";

/** The keys in use, as `KeyboardEvent.key` names them. Letters are lower case. */
type Named =
  | "Enter"
  | "Escape"
  | "Tab"
  | "Backspace"
  | "Delete"
  | "ArrowUp"
  | "ArrowDown"
  | "ArrowLeft"
  | "ArrowRight"
  | "Home"
  | "End"
  | "PageUp"
  | "PageDown";
/** Each character of `S`, as a union. */
type Chars<S extends string> = S extends `${infer C}${infer Rest}`
  ? C | Chars<Rest>
  : never;
type Letter = Chars<"abcdefghijklmnopqrstuvwxyz">;
type Digit = Chars<"0123456789">;

/** A key after the modifiers it needs, in this order. */
export type Shortcut = `${"" | "Mod+"}${"" | "Alt+"}${"" | "Shift+"}${
  | Named
  | Letter
  | Digit}`;

/** The part of a keyboard event that a shortcut reads. */
export interface KeyPress {
  readonly key: string;
  readonly ctrlKey: boolean;
  readonly metaKey: boolean;
  readonly altKey: boolean;
  readonly shiftKey: boolean;
}

/**
 * A `keydown` handler that gives the action of the shortcut pressed, or null. A shortcut
 * matches when its modifiers, and no others, are held. Letters match in either case.
 * With Shift, a digit gives its symbol on most keyboards, so `Shift+1` seldom matches.
 */
export function onKey<A extends Tagged>(
  shortcuts: { readonly [S in Shortcut]?: A },
): (event: KeyPress) => A | null {
  const held = (event: KeyPress): Record<Modifier, boolean> => ({
    Mod: event.ctrlKey || event.metaKey,
    Alt: event.altKey,
    Shift: event.shiftKey,
  });
  return (event) => {
    const pressed = held(event);
    for (const [shortcut, action] of Object.entries(shortcuts)) {
      const parts = shortcut.split("+");
      const key = parts.pop()!;
      const wanted = new Set(parts);
      const modifiers = Object.entries(pressed) as [Modifier, boolean][];
      if (
        key.toLowerCase() === event.key.toLowerCase() &&
        modifiers.every(([modifier, down]) => down === wanted.has(modifier))
      ) return action ?? null;
    }
    return null;
  };
}
