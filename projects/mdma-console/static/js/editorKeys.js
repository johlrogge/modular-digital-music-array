// Who gets a key while the editor is open, and what the editor does with it (ADR-067 section 9). Nothing here
// touches the page. The editor listens in the capture phase only while it is open and asks keyRoute about every
// keydown, so no page handler (player.js, rowWorld.js's bare page keys, timeline.ts) sees a key. Two questions are kept apart:
// whether a key reaches the page (never, while the editor is open) and whether its default action is taken
// (only for a key the editor acts on: it calls preventDefault, notably for ', which would open Firefox's
// quick find). Tab, a control's Enter and Space, and the browser's own shortcuts keep their defaults. Match on
// e.key, never e.code: the keys the ADR keeps off [ ] { } \ | ~ and backtick are the ones a Swedish layout types
// with AltGr. The keys that move are one table (KEYMAP); the help lists the same table. The keys that move the play
// position (arrows, page keys, , . and ') are transportKeys.js's, shared with the deck; KEYMAP lists its rows.
import { ADOPT_KEY, EMPTY_LOOP, PHRASE_KINDS, REVERT_KEY, selectionSpan } from "./editorLogic.js";
import { altGr, typedKey } from "./keys.js";
import { isModifierKey, SLOT_RANGE, slotAfter, TRANSPORT, cycleStep, transportKey } from "./transportKeys.js";

/**
 * The keymap, once: the editor's reducer reads it and the help is drawn from it. A row without an `effect` is only
 * documented (its keys are handled by the reducer's own rules). A row with `mode: "grid"` only acts in grid mode.
 * `label` names the keys in the help when they do not show (Space).
 * The keymap shown under the editor (keymapOf) is drawn from the same rows: `group` (Move, Cues, Play, Grid, Edit, View)
 * and `short` (a few words) name a row in it. `always` rows show in every mode.
 * @type {{ keys: string[], label?: string, mode?: "grid", text: string, group: string, short: string, always?: boolean, effect?: string | { move: string, dir: number } | { cueEdit: string } | { grid: string, dir?: number, step?: number } | { sections: "tail", dir: number } }[]}
 */
export const KEYMAP = [
  { keys: ["j"], text: "Beat back", group: "Move", short: "beat back", effect: { move: "beat", dir: -1 } },
  { keys: ["k"], text: "Beat forward", group: "Move", short: "beat fwd", effect: { move: "beat", dir: 1 } },
  { keys: ["J"], text: "Bar back", group: "Move", short: "bar back", effect: { move: "bar", dir: -1 } },
  { keys: ["K"], text: "Bar forward", group: "Move", short: "bar fwd", effect: { move: "bar", dir: 1 } },
  { keys: ["h"], text: "16 bars back", group: "Move", short: "16 bars back", effect: { move: "phrase", dir: -1 } },
  { keys: ["l"], text: "16 bars forward (to the next guide)", group: "Move", short: "16 bars fwd", effect: { move: "phrase", dir: 1 } },
  { keys: ["H"], text: "Previous memory cue or memory loop", group: "Move", short: "prev memory", effect: { move: "memory", dir: -1 } },
  { keys: ["L"], text: "Next memory cue or memory loop", group: "Move", short: "next memory", effect: { move: "memory", dir: 1 } },
  ...TRANSPORT.filter((r) => r.group === "Move"),
  { keys: ["1-9"], text: "Count before a move, 0 continues it: 16K is 16 bars", group: "Move", short: "count" },
  ...TRANSPORT.filter((r) => r.group === "Cues"),
  { keys: ["''"], text: "Jump back to where the cursor was before the last jump or pause", group: "Cues", short: "jump back" },
  { keys: ["m"], text: "then a slot, as ': set that hot cue on the cursor's beat; it replaces your cue there and hides rekordbox's (a count is ignored). On a selection (v) it saves the selection as a hot loop in that slot instead; a selection of no beats is refused", group: "Cues", short: "set cue", effect: "cue" },
  { keys: ["mm"], text: "Set a memory cue on the cursor's beat (H and L visit it); a second one there writes nothing. On a selection (v) it saves the selection as a memory loop instead; the selection stays, so mA can make it a hot loop too", group: "Cues", short: "memory cue" },
  { keys: ["ml"], text: "Like the track, or unlike it, as m does on the page", group: "Cues", short: "like" },
  { keys: ["v"], text: "Select from the cursor's beat: every move (and jump) takes the other end to the cursor's beat, either way; the selection stays until Esc. v again starts a new one at the cursor", group: "Cues", short: "select", effect: "select" },
  { keys: ["d"], text: "then d, m or a slot, as ': delete your cues (any other key cancels; a count is ignored); dp removes the cursor's phrase start. rekordbox's cues stay, and one your hot cue hid shows again. Put a deleted cue back with u", group: "Cues", short: "delete cue", effect: "delete" },
  { keys: ["dd"], text: "Delete all your cues (hot and memory) on the cursor's beat", group: "Cues", short: "delete on beat" },
  { keys: ["dm"], text: "Delete your memory cue or memory loop on the cursor's beat (a loop's start); your hot cue there stays", group: "Cues", short: "delete memory" },
  { keys: ["dA"], label: "dA-dH", text: "Delete your hot cue or hot loop in that slot wherever it is, as ' jumps to it from anywhere", group: "Cues", short: "delete hot cue" },
  { keys: [ADOPT_KEY], text: "Make rekordbox's cues yours: the same cues on the same beats, now yours to delete and move, and what goes to the stick. One undo step; opening a track writes nothing", group: "Cues", short: "make yours", effect: { cueEdit: "adopt" } },
  { keys: [REVERT_KEY], text: "Back to rekordbox's cues: drops every cue edit since they became yours (asks first; one undo step)", group: "Cues", short: "back to rekordbox", effect: "cues-revert" },
  { keys: [" "], label: "Space", text: "Listen from the cursor; again pauses where it is and puts the cursor there (b, p and mA to mH act on it); again resumes. '' returns to where the cursor was before the pause. While the editor's own preview runs, moving the cursor moves the preview too", group: "Play", short: "listen / pause", effect: "preview" },
  { keys: ["c"], text: "Click along the grid while listening, on or off; a running preview restarts from the cursor", group: "Play", short: "click", effect: "click" },
  { keys: ["+", "="], text: "Zoom in", group: "View", short: "zoom in", effect: "zoom-in" },
  { keys: ["-"], text: "Zoom out", group: "View", short: "zoom out", effect: "zoom-out" },
  { keys: ["?"], text: "This help", group: "View", short: "help", effect: "help" },
  { keys: ["T"], text: "Grid mode until Esc (status GRID); a count before it carries on: 10T then l is 10 ms", group: "Grid", short: "grid mode" },
  { keys: ["t"], text: "Grid mode for the next key only (10tl is 10 ms)", group: "Grid", short: "grid once" },
  { keys: ["h"], mode: "grid", label: "h (grid mode)", text: "Shift the grid 1 ms earlier (a count multiplies: 10h is 10 ms)", group: "Grid", short: "1 ms earlier", effect: { grid: "nudge", dir: -1, step: 1 } },
  { keys: ["l"], mode: "grid", label: "l (grid mode)", text: "Shift the grid 1 ms later", group: "Grid", short: "1 ms later", effect: { grid: "nudge", dir: 1, step: 1 } },
  { keys: ["H"], mode: "grid", label: "H (grid mode)", text: "Shift the grid 10 ms earlier (a count multiplies: 5H is 50 ms); the cues move with their beats", group: "Grid", short: "10 ms earlier", effect: { grid: "nudge", dir: -1, step: 10 } },
  { keys: ["L"], mode: "grid", label: "L (grid mode)", text: "Shift the grid 10 ms later (a count multiplies: 5L is 50 ms); the cues follow", group: "Grid", short: "10 ms later", effect: { grid: "nudge", dir: 1, step: 10 } },
  { keys: ["b"], mode: "grid", label: "b (grid mode)", text: "Bar start here: the cursor's beat becomes beat 1 of its bar (no beat moves)", group: "Grid", short: "bar start", effect: { grid: "bar" } },
  { keys: ["B"], mode: "grid", label: "B (grid mode)", text: "Bar 1 here: the cursor's beat becomes beat 1", group: "Grid", short: "bar 1", effect: { grid: "phrase" } },
  { keys: ["R"], mode: "grid", label: "R (grid mode)", text: "Revert to the grid beneath, the imported one", group: "Grid", short: "revert", effect: { grid: "revert" } },
  { keys: ["p"], text: "then a type: a phrase of that type starts on the cursor's bar (" + PHRASE_KINDS.map((k) => k.key + " " + k.name).join(", ") + "); on a bar that starts one already it changes its type. A phrase runs to the next start or the track's end; the 16-bar lines are guides, every 16 bars from each start. Any other key cancels; a count is ignored. u undoes it", group: "Phrases", short: "phrase start", effect: "place" },
  { keys: ["dp"], text: "Remove the start of the cursor's phrase: the phrase before it runs on", group: "Phrases", short: "remove phrase" },
  { keys: [">"], text: "Move the next phrase start after the cursor 1 bar later (a count multiplies: 4> is 4 bars). In grid mode too; u undoes it", group: "Phrases", short: "next start later", effect: { sections: "tail", dir: 1 } },
  { keys: ["<"], text: "Move the next phrase start after the cursor 1 bar earlier (a count multiplies)", group: "Phrases", short: "next start earlier", effect: { sections: "tail", dir: -1 } },
  { keys: ["u"], text: "Undo the last edit, as far back as the node remembers it, in or out of grid mode; u undoes grid and cue edits (cues you set or deleted too) in one history", group: "Edit", short: "undo", effect: { grid: "undo" } },
  { keys: ["U"], text: "Redo the grid or cue edit undone, until you make a new edit (U redoes grid and cue edits in order)", group: "Edit", short: "redo", effect: { grid: "redo" } },
  { keys: ["Esc"], text: "Clear a count, leave the selection, leave grid mode, close help, leave", group: "View", short: "back / leave", always: true },
];

/** Which keymap shows for a key state: grid mode, a pending ', m, d or p, or normal. @param {KeyState} state @returns {"normal" | "grid" | "'" | "m" | "d" | "p"} */
export const keymapMode = (state) => state.pending ?? (state.grid ? "grid" : "normal");

/**
 * What the keymap under the editor shows for a key state, from KEYMAP: groups of { keys, label } in the table's order
 * (keymapOfMode for the state's mode). @param {KeyState} state
 */
export const keymapOf = (state) => keymapOfMode(keymapMode(state));

/**
 * What the keymap shows in `mode`: groups of { keys, label } in the table's order.
 * Normal mode: every row outside grid mode. Grid mode (T or t): the grid-mode keys, and every other row whose key grid
 * mode does not take over (GRID_EFFECTS), since those still work. After ', m, d or p: the keys that finish it (after p
 * the phrase types' letters). Esc shows in every mode.
 * @param {"normal" | "grid" | "'" | "m" | "d" | "p"} mode
 * @returns {{ mode: "normal" | "grid" | "'" | "m" | "d" | "p", groups: { name: string, items: { keys: string, label: string }[] }[] }}
 */
export function keymapOfMode(mode) {
  const item = (/** @type {typeof KEYMAP[number]} */ r) => ({ keys: r.mode ? r.keys.join("/") : (r.label ?? r.keys.join("/")), label: r.short });
  const shortOf = (/** @type {(r: typeof KEYMAP[number]) => boolean} */ is) => /** @type {typeof KEYMAP[number]} */ (KEYMAP.find(is)).short;
  /** @param {{ name: string, items: { keys: string, label: string }[] }[]} groups */
  const withAlways = (groups) => ({ mode, groups: [...groups, { name: "Out", items: KEYMAP.filter((r) => r.always).map(item) }] });
  if (mode === "'") return withAlways([{ name: "Then", items: [{ keys: SLOT_RANGE, label: shortOf((r) => r.keys[0] === "'") }, { keys: "'", label: shortOf((r) => r.keys[0] === "''") }] }]);
  if (mode === "m") return withAlways([{ name: "Then", items: [{ keys: SLOT_RANGE, label: shortOf((r) => r.effect === "cue") }, ...["m", "l"].map((key) => ({ keys: key, label: shortOf((r) => r.keys[0] === "m" + key) }))] }]);
  if (mode === "d") return withAlways([{ name: "Then", items: KEYMAP.filter((r) => r.keys[0].length === 2 && r.keys[0][0] === "d").map(item) }]);
  if (mode === "p") return withAlways([{ name: "Then", items: PHRASE_KINDS.map((k) => ({ keys: k.key, label: k.name })) }]);
  const taken = (/** @type {typeof KEYMAP[number]} */ r) => r.keys.some((k) => GRID_EFFECTS.has(k));
  const rows = KEYMAP.filter((r) => !r.always && (mode === "grid" ? r.mode === "grid" || (!r.mode && !taken(r)) : !r.mode));
  const names = [...new Set(rows.map((r) => r.group))];
  return withAlways(names.map((name) => ({ name, items: rows.filter((r) => r.group === name).map(item) })));
}

/** The effect of each single key of the table, outside grid mode (`mode` unset) and in it (`mode: "grid"`, over the other). */
const effectsOf = (mode) => new Map(KEYMAP.filter((r) => r.effect && r.mode === mode).flatMap((r) => r.keys.map((k) => [k, r.effect])));
const EFFECTS = effectsOf(undefined);
const GRID_EFFECTS = effectsOf("grid");

/** A browser or OS shortcut: Ctrl or Meta held. Not when the layout types a symbol with them (AltGr). */
const isChord = (e) => (e.ctrlKey || e.metaKey) && !altGr(e);

/**
 * Who gets a keydown. `yielded` is true while a menu or confirm is open over it: the key is theirs.
 * - "pass": the page's, untouched.
 * - "browser": a chord. No page handler sees it, and its default (reload, copy, ...) happens.
 * - "contain": any other key. No page handler sees it; what the editor does with it, and whether its default is
 *   taken, is editorKey's answer (Tab moves between the editor's controls, Enter and Space press the focused one).
 * @param {import("./keys.js").KeyLike} e
 * @param {boolean} [yielded]
 * @returns {"pass" | "browser" | "contain"}
 */
export function keyRoute(e, yielded = false) {
  if (yielded) return "pass";
  return isChord(e) ? "browser" : "contain";
}

/**
 * A keydown as the reducer takes it. A character typed with AltGr has no modifiers: it is what was typed.
 * @param {KeyboardEvent} e
 */
export function keyOf(e) {
  const typed = altGr(e);
  return { key: typedKey(e), ctrl: !typed && e.ctrlKey, alt: !typed && e.altKey, meta: e.metaKey, shift: e.shiftKey, repeat: e.repeat, control: !!e.target?.closest?.("button,a,select,input,textarea"), field: !!e.target?.closest?.("select,input,textarea") };
}

/**
 * @typedef {{ anchorMs: number }} Selection a selection (v): from its anchor beat to the cursor's beat, either way round (editorLogic selectionSpan)
 * @typedef {{ count: string, pending: "'" | "m" | "d" | "p" | null, help: boolean, grid: "sticky" | "once" | null, selection: Selection | null }} KeyState a count being typed, a ', m, d or p waiting for its letter, the help showing, grid mode (T until Esc, t for one action), the selection (until Esc)
 */
export const initialKeys = () => /** @type {KeyState} */ ({ count: "", pending: null, help: false, grid: null, selection: null });

/** What v says without a beat grid: a selection is between beats. */
export const NO_GRID_TO_SELECT = "No beat grid to select on";

/** What the status line shows: GRID in grid mode, then the half-typed command, the count or the '. @param {KeyState} s */
export const pendingText = (s) => [s.grid && "GRID", s.count || s.pending].filter(Boolean).join(" ");

/** The keys that press a button, link or field the key went to (its activation keys): that control's, not the editor's. */
const CONTROL_KEYS = new Set([" ", "Enter"]);

/**
 * One step of the editor's keys: the new state and what to do.
 * effect: "none" (not the editor's: its default stays), "consumed" (taken, nothing to do), "leave", "help"
 * (the help was toggled: state.help says whether it shows), "zoom-in", "zoom-out", "preview", "click", "select" (the selection
 * started or was left: state.selection says which), { move: "beat" | "bar" | "phrase" | "memory", dir: 1 | -1, n },
 * { jump: "A".."H" | "back" }, { cue: "A".."H" } (m then the capital), "like" (ml: like the track, or unlike it),
 * { stepSize: n } (, or .: the step size n becomes this), { sections: "place", kind } (p then a type's letter), { sections: "remove" } (dp), { sections: "tail", dir: 1 | -1, n } (> or <: the next
 * phrase start after the cursor n bars later or earlier, in grid mode too) or
 * { refuse: words } (nothing done; the editor says why, as for a slot typed in lower case).
 * The keys that move the play position are transportKeys.js's: ← and → move n beats (`step`, the deck's step size,
 * times the count). A held key repeats only moves. A selection is kept through every other key (moves extend it) until Esc.
 * @param {KeyState} state
 * @param {{ key: string, ctrl?: boolean, alt?: boolean, meta?: boolean, shift?: boolean, repeat?: boolean, control?: boolean, field?: boolean, beat?: number | null, step: number }} k control: the key went to a button, link or field; field: to a select or text field; beat: the cursor's beat (ms, editorLogic beatAt), null without a grid; step: the deck's step size n
 * @returns {{ state: KeyState, effect: any }}
 */
export function editorKey(state, k) {
  const out = step(state, k);
  return k.repeat && !(out.effect && out.effect.move) ? { state, effect: out.effect === "none" ? "none" : "consumed" } : out;
}

function step(state, k) {
  const none = { state, effect: "none" };
  if (isModifierKey(k.key) || k.ctrl || k.alt || k.meta || (k.control && CONTROL_KEYS.has(k.key))) return none;
  const cleared = { ...state, count: "", pending: null };
  // After any key but a digit or Esc, acted on or ignored: a one-shot grid mode (t) is over, a sticky one (T) stays until Esc.
  const after = { ...cleared, grid: state.grid === "sticky" ? state.grid : null };
  if (k.key === "Escape") {
    if (state.count || state.pending) return { state: cleared, effect: "consumed" };
    if (state.selection) return { state: { ...cleared, selection: null }, effect: "select" };
    if (state.grid) return { state: { ...cleared, grid: null }, effect: "consumed" };
    return state.help ? { state: { ...cleared, help: false }, effect: "help" } : { state, effect: "leave" };
  }
  if (state.pending) {
    const named = slotAfter(k.key);
    const slot = "slot" in named ? named.slot : null;
    // A slot's letter in lower case is none, except where it is a command of its own (mm, ml, dd, dm, checked first).
    const miss = "miss" in named && named.miss ? { refuse: named.miss } : "consumed";
    if (state.pending === "m") {
      if (k.key === "l") return { state: after, effect: "like" }; // a selection stays: nothing is made of it
      const set = k.key === "m" ? { cueEdit: "memory" } : slot ? { cue: slot } : null;
      if (!set || !state.selection) return { state: after, effect: set ?? miss };
      // On a selection: a loop over it, never one of no beats (nor one beat made of none).
      const loop = selectionSpan(state.selection.anchorMs, k.beat ?? state.selection.anchorMs);
      return { state: after, effect: loop.toMs > loop.fromMs ? { ...set, loop } : { refuse: EMPTY_LOOP } };
    }
    if (state.pending === "p") {
      // A phrase type's letter (lower case: these are no slots); any other key cancels.
      const kind = PHRASE_KINDS.find((t) => t.key === k.key)?.kind;
      return { state: after, effect: kind ? { sections: "place", kind } : "consumed" };
    }
    if (state.pending === "d") {
      if (k.key === "p") return { state: after, effect: { sections: "remove" } };
      const target = k.key === "d" ? "beat" : k.key === "m" ? "memory" : slot && { hot: slot };
      return { state: after, effect: target ? { cueEdit: "delete", target } : miss };
    }
    const jump = k.key === "'" ? "back" : slot;
    return { state: after, effect: jump ? { jump } : miss };
  }
  if (/^[0-9]$/.test(k.key) && (k.key !== "0" || state.count)) return { state: { ...state, count: state.count + k.key }, effect: "consumed" };
  if (k.key === "T" || k.key === "t") return { state: { ...state, grid: k.key === "T" ? "sticky" : "once" }, effect: "consumed" }; // a count typed before it carries on
  const count = Number(state.count) || 1;
  const moved = transportKey({ key: k.key, shiftKey: k.shift });
  // A focused select (or field) keeps the keys that move in it, as a control keeps Space and Enter.
  if (moved && "move" in moved && k.field) return none;
  if (moved) {
    if ("prefix" in moved) return { state: { ...after, pending: "'" }, effect: "consumed" };
    if ("cycle" in moved) return { state: after, effect: { stepSize: cycleStep(k.step, moved.cycle) } }; // a count is ignored
    return { state: after, effect: { ...moved, n: count * (moved.move === "beat" ? k.step : 1) } };
  }
  const effect = (state.grid && GRID_EFFECTS.get(k.key)) || EFFECTS.get(k.key);
  if (!effect) return { state: after, effect: "none" };
  if (effect === "cue") return { state: { ...after, pending: "m" }, effect: "consumed" }; // `after` has no count: one typed before m is ignored
  if (effect === "delete") return { state: { ...after, pending: "d" }, effect: "consumed" }; // no count either
  if (effect === "place") return { state: { ...after, pending: "p" }, effect: "consumed" }; // nor here
  if (effect === "help") return { state: { ...after, help: !state.help }, effect };
  if (effect === "select") return typeof k.beat === "number" ? { state: { ...after, selection: { anchorMs: k.beat } }, effect } : { state: after, effect: { refuse: NO_GRID_TO_SELECT } };
  return { state: after, effect: typeof effect === "string" || !("dir" in effect) ? effect : { ...effect, n: count } };
}
