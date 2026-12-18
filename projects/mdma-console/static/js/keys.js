// @ts-check
// Keys, named once. Pure: it reads a KeyboardEvent's fields (key, the modifiers) and nothing else.
// Row and shortcut keys use noModifiers; bare is only for matching a typed character ("?", "+", "/").

/**
 * @typedef {object} KeyLike a KeyboardEvent, or anything shaped like it
 * @property {string} key
 * @property {string} [code]
 * @property {boolean} [shiftKey]
 * @property {boolean} [ctrlKey]
 * @property {boolean} [altKey]
 * @property {boolean} [metaKey]
 * @property {(name: string) => boolean} [getModifierState]
 */

/**
 * AltGr is held: a layout types a character with it (the "@" of Alt Gr+2 on a Swedish keyboard). Windows
 * reports it as Ctrl and Alt together; others say AltGraph. It is a way to type, not a shortcut.
 * @param {KeyLike} e
 */
export const altGr = (e) => (!!e.ctrlKey && !!e.altKey) || !!(e.getModifierState && e.getModifierState("AltGraph"));

/** @param {KeyLike} e */
const isLetter = (e) => e.key.length === 1 && e.key.toLowerCase() !== e.key.toUpperCase();

/**
 * The key a press types: a letter is upper case when Shift is held and lower case when not, whatever Caps Lock
 * says (it flips what `key` reports); any other key is `key` as it is.
 * @param {KeyLike} e
 */
export const typedKey = (e) => (isLetter(e) ? (e.shiftKey ? e.key.toUpperCase() : e.key.toLowerCase()) : e.key);

/**
 * The chord of a key press as a name: "Shift+N", "Alt+ArrowUp", "m". A letter is upper case when Shift
 * is held and lower case when not, whatever Caps Lock says (it flips what `key` reports). Shift is
 * named only for letters and named keys ("Shift+ArrowUp"): a single other character is whatever the
 * layout typed ("?" is Shift++ on a Swedish layout, so it is "?"). With AltGr, Ctrl and Alt are not
 * named: the character is what was typed.
 * @param {KeyLike} e
 */
export function chord(e) {
  const key = typedKey(e);
  const typed = altGr(e);
  const named = isLetter(e) || e.key.length > 1;
  return [!typed && e.ctrlKey && "Ctrl", !typed && e.altKey && "Alt", e.metaKey && "Meta", named && e.shiftKey && "Shift", key].filter(Boolean).join("+");
}

/**
 * No Ctrl, Alt or Meta: a key for the page, not a shortcut of the browser or the system. A character
 * typed with AltGr is bare.
 * @param {KeyLike} e
 */
export const bare = (e) => altGr(e) || noModifiers(e);

/**
 * No Ctrl, Alt or Meta at all, AltGr included: for a key matched by its physical `code`, not by the
 * character it types.
 * @param {KeyLike} e
 */
export const noModifiers = (e) => !e.ctrlKey && !e.altKey && !e.metaKey && !altGr(e);
