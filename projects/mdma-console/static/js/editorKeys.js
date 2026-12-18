// Who gets a key while the editor is open (ADR-067 section 9). Nothing here touches the page.
// The editor listens in the capture phase only while it is open and asks keyRoute about every keydown, so
// no page handler (player.js, lists.js rowNav, timeline.js) sees a key. Two questions are kept apart:
// whether a key reaches the page (never, while the editor is open) and whether its default action is
// taken (only for a key the editor acts on). Tab, a control's Enter and Space, and the browser's own
// shortcuts keep their defaults. Match on e.key, never e.code: the keys the ADR keeps off [ ] { } \ | ~
// and backtick are the ones a Swedish layout types with AltGr.

/**
 * A browser or OS shortcut: Ctrl or Meta held. Not when the layout types a symbol with them: AltGr is
 * reported as Ctrl+Alt on Windows, and as AltGraph on other systems.
 */
function isChord(e) {
  const altGr = (e.ctrlKey && e.altKey) || (typeof e.getModifierState === "function" && e.getModifierState("AltGraph"));
  return (e.ctrlKey || e.metaKey) && !altGr;
}

/**
 * What the editor does with a keydown. `yielded` is true while a menu or confirm is open over it: the key is theirs.
 * - "pass": the page's, untouched.
 * - "leave": Esc; the editor closes, and the key goes no further and does nothing else.
 * - "browser": a chord. No page handler sees it, and its default (reload, copy, ...) happens.
 * - "contain": any other key. No page handler sees it, and its default happens (Tab moves between the
 *   editor's controls, Enter and Space press the focused one); the editor acts on none of them yet.
 */
export function keyRoute(e, yielded = false) {
  if (yielded) return "pass";
  if (isChord(e)) return "browser";
  return e.key === "Escape" ? "leave" : "contain";
}
