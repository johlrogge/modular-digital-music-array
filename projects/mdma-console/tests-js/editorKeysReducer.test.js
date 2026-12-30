// The editor's keys as a reducer (ADR-067 section 9): editorKey(state, key) gives the new state and the effect.
// Pure: a key is a plain { key, ctrl, alt, meta, shift, repeat }.
import { KEYMAP, editorKey, initialKeys, keyOf, keymapOf, pendingText } from "../static/js/editorKeys.js";
import { TRANSPORT } from "../static/js/transportKeys.js";

function same(actual, expected) {
  const [a, e] = [JSON.stringify(actual), JSON.stringify(expected)];
  if (a !== e) throw new Error("expected " + e + ", got " + a);
}

const k = (key, mods = {}) => ({ key, ...mods });

/** Press the keys in turn (a string of single keys, or an array); the effects of each and the last state. */
function press(keys, state = initialKeys()) {
  const effects = [];
  for (const key of typeof keys === "string" ? [...keys] : keys) {
    const out = editorKey(state, typeof key === "string" ? k(key) : key);
    state = out.state;
    effects.push(out.effect);
  }
  return { state, effects, last: effects[effects.length - 1] };
}

const flat = (shown) => shown.groups.flatMap((g) => g.items.map((i) => g.name + ":" + i.keys));

Deno.test("keymap view: normal mode shows Move, Cues, Play, Grid entry, Edit and View from the keymap, none of the grid-mode keys", () => {
  const shown = keymapOf(press("").state);
  same(shown.mode, "normal");
  same(shown.groups.map((g) => g.name), ["Move", "Cues", "Play", "View", "Grid", "Phrases", "Edit", "Out"]);
  const keys = flat(shown);
  for (const want of ["Move:j", "Move:K", "Cues:'", "Cues:m", "Play:Space", "View:+/=", "Grid:T", "Grid:t", "Edit:u"]) same([want, keys.includes(want)], [want, true]);
  same(keys.includes("Grid:b"), false); // b is a grid-mode key
  same(keys.includes("Grid:h"), false);
});

Deno.test("keymap view: grid mode (T or t) shows the grid keys and every other key it leaves working; Esc is always there", () => {
  const normal = flat(keymapOf(initialKeys()));
  for (const typed of ["T", "t"]) {
    const shown = keymapOf(press(typed).state);
    same(shown.mode, "grid");
    const keys = flat(shown);
    // The keys grid mode takes over (h l H L) are the grid's, in the Grid group; the moves j k J K, Space, c and the rest still work and show.
    for (const still of ["Move:j", "Move:k", "Move:J", "Move:K", "Move:1-9", "Play:Space", "Play:c", "Cues:m", "View:+/=", "Edit:u", "Edit:U", "Out:Esc"]) same([still, keys.includes(still)], [still, true]);
    for (const grid of ["Grid:h", "Grid:l", "Grid:H", "Grid:L", "Grid:b", "Grid:B", "Grid:R"]) same([grid, keys.includes(grid)], [grid, true]);
    for (const taken of ["Move:h", "Move:l", "Move:H", "Move:L"]) same([taken, keys.includes(taken)], [taken, false]); // the phrase and memory moves are not what h l H L do here
    // Derived, not listed: every normal-mode key whose reducer effect is not overridden in grid mode is still shown.
    const overridden = new Set(["h", "l", "H", "L"]);
    for (const entry of normal) if (!overridden.has(entry.split(":")[1])) same([entry, keys.includes(entry)], [entry, true]);
  }
  same(keymapOf(press("Tt").state).mode, "grid");
  same(keymapOf(press("T", initialKeys()).state), keymapOf(press("t").state)); // sticky and once look alike
});

Deno.test("keymap view: after ' or m only the keys that finish it, the slots as capitals A-H, and it follows the mode back", () => {
  const jump = keymapOf(press("'").state);
  same([jump.mode, flat(jump)], ["'", ["Then:A-H", "Then:'", "Out:Esc"]]);
  same(jump.groups[0].items[0].label, "jump to cue");
  const set = keymapOf(press("m").state);
  same([set.mode, flat(set)], ["m", ["Then:A-H", "Then:m", "Then:l", "Out:Esc"]]);
  same(set.groups[0].items.map((i) => i.label), ["set cue", "memory cue", "like"]);
  same(keymapOf(press("'A").state).mode, "normal"); // the jump is done
  same(keymapOf(press("T'").state).mode, "'"); // a pending prefix wins over grid mode
  same(keymapOf(press("Ta", press("T").state).state).mode, "grid"); // a sticky grid mode stays
  same(keymapOf(press([k("Escape")], press("T").state).state).mode, "normal");
});

Deno.test("keymap view: every item has a label and it uses only keymap rows", () => {
  for (const state of ["", "T", "'", "m", "d"].map((s) => press(s).state)) {
    for (const g of keymapOf(state).groups) for (const i of g.items) same([i.keys, typeof i.label, i.label.length > 0], [i.keys, "string", true]);
  }
  const shorts = new Set(KEYMAP.map((r) => r.short));
  same(keymapOf(initialKeys()).groups.flatMap((g) => g.items).every((i) => shorts.has(i.label)), true);
});

Deno.test("each motion key moves one step, left key earlier", () => {
  const table = { j: ["beat", -1], k: ["beat", 1], J: ["bar", -1], K: ["bar", 1], h: ["phrase", -1], l: ["phrase", 1], H: ["memory", -1], L: ["memory", 1] };
  for (const [key, [move, dir]] of Object.entries(table)) same([key, press(key).last], [key, { move, dir, n: 1 }]);
});

Deno.test("a count repeats the next motion: 16K, 2l, 10j; 0 continues a count but does not start one", () => {
  same(press("16K").last, { move: "bar", dir: 1, n: 16 });
  same(press("2l").last, { move: "phrase", dir: 1, n: 2 });
  same(press("10j").last, { move: "beat", dir: -1, n: 10 });
  same(press("0j").last, { move: "beat", dir: -1, n: 1 });
  same(press("0").last, "none");
  same(press("0").state, initialKeys());
});

Deno.test("Space is the preview toggle, listed in the help as Space; a focused control keeps its Space", () => {
  same(press(" ").last, "preview");
  same(press("5 ").last, "preview");
  same(press("5 ").state, initialKeys());
  for (const key of [" ", "Enter"]) same(editorKey(initialKeys(), { key, control: true }), { state: initialKeys(), effect: "none" });
  same(editorKey(initialKeys(), { key: "j", control: true }).effect, { move: "beat", dir: -1, n: 1 }); // only its activation keys are the control's
  same(KEYMAP.find((r) => r.effect === "preview").label, "Space");
  same(editorKey(initialKeys(), { key: " ", repeat: true }).effect, "consumed"); // a held Space does not toggle again
});

Deno.test("the keymap and the help say what Space and H/L now do, from KEYMAP", () => {
  const space = KEYMAP.find((r) => r.effect === "preview");
  same([space.short, /paus/i.test(space.text)], ["listen / pause", true]);
  const coarse = KEYMAP.filter((r) => r.mode === "grid" && (r.keys[0] === "H" || r.keys[0] === "L"));
  same(coarse.map((r) => r.short), ["10 ms earlier", "10 ms later"]);
  same(KEYMAP.some((r) => JSON.stringify(r).includes("half")), false);
  const grid = flat(keymapOf(press("T").state));
  same(grid.includes("Grid:H"), true);
});

Deno.test("c is the click toggle, a plain letter on a Swedish layout; a held c toggles once; it is no hot cue outside '", () => {
  same(press("c").last, "click");
  same(press("5c").last, "click");
  same(press("5c").state, initialKeys());
  same(editorKey(initialKeys(), { key: "c", repeat: true }).effect, "consumed");
  same(editorKey(initialKeys(), { key: "c", ctrl: true }).effect, "none"); // Ctrl+C is the browser's
  same(press("'C").last, { jump: "C" }); // after ' its capital names the hot cue
  same(KEYMAP.find((r) => r.effect === "click").keys, ["c"]);
});

Deno.test("a count is used once; the next motion is a single step", () => {
  same(press("3kk").last, { move: "beat", dir: 1, n: 1 });
  same(press("3k").state, initialKeys());
});

Deno.test("a count shows in the status line and a key that is no motion drops it", () => {
  same(pendingText(press("16").state), "16");
  same(pendingText(press("16x").state), "");
  same(press("16x").last, "none");
});

Deno.test("'A to 'H jump to the hot cue, capitals only; '' jumps back", () => {
  for (const l of "ABCDEFGH") same(press("'" + l).last, { jump: l });
  // Lower case after ' is never a slot (Joakim, Ludwig 1688): it does nothing but say the slots are capitals.
  for (const l of "abcdefgh") same([l, press("'" + l).last, press("'" + l).state], [l, { refuse: "Hot cues are A-H" }, initialKeys()]);
  same(press("''").last, { jump: "back" });
  same(press("'").state, { count: "", pending: "'", help: false, grid: null, selection: null });
  same(pendingText(press("'").state), "'");
});

Deno.test("' followed by something that is no mark cancels, and that key does nothing", () => {
  for (const key of ["i", "z", "j", "5", "?", "+", " "]) {
    const out = press(["'", key]);
    same([key, out.last, out.state], [key, "consumed", initialKeys()]);
  }
});

Deno.test("Shift going down between ' and A is no part of the command", () => {
  const out = press(["'", k("Shift", { shift: true }), k("A", { shift: true })]);
  same(out.effects, ["consumed", "none", { jump: "A" }]);
});

Deno.test("a count before a jump is dropped: jumps are not counted motions", () => {
  const out = press("3'A");
  same(out.last, { jump: "A" });
  same(out.state, initialKeys());
});

Deno.test("mA to mH set the hot cue, capitals only; m is a pending prefix like '", () => {
  for (const l of "ABCDEFGH") same(press("m" + l).last, { cue: l });
  // Lower case after m is never a slot (mm and ml are): ma to mh set nothing and say the slots are capitals.
  for (const l of "abcdefgh") same([l, press("m" + l).last, press("m" + l).state], [l, { refuse: "Hot cues are A-H" }, initialKeys()]);
  same(press("m").state, { count: "", pending: "m", help: false, grid: null, selection: null });
  same(press("m").last, "consumed");
  same(pendingText(press("m").state), "m");
  same(press("mA").state, initialKeys());
});

Deno.test("a count before m is ignored: the cue is set once, on the cursor's beat", () => {
  const out = press("16mA");
  same(out.last, { cue: "A" });
  same(out.state, initialKeys());
  same(pendingText(press("16m").state), "m"); // the count is gone as soon as m is typed
});

Deno.test("ml likes the track (ADR-067 section 9); a held l does not; a count, a selection and grid mode leave it working", () => {
  same(press("ml").last, "like");
  same(press("ml").state, initialKeys());
  same(press("16ml").last, "like");
  same(press(["m", k("l", { repeat: true })]).last, "consumed");
  const sel = press([at("v", 1000), at("K", 3000)]).state;
  same([press("ml", sel).last, press("ml", sel).state.selection], ["like", { anchorMs: 1000 }]);
  same(press("Tml").last, "like");
  same(flat(keymapOf(initialKeys())).includes("Cues:ml"), true);
});

Deno.test("m followed by something that is no slot cancels, and that key does nothing", () => {
  for (const key of ["i", "z", "j", "5", "?", "+", " ", "'"]) {
    const out = press(["m", key]);
    same([key, out.last, out.state], [key, "consumed", initialKeys()]);
  }
});

Deno.test("mm sets a memory cue on the cursor's beat; a held key does nothing", () => {
  same(press("mm").last, { cueEdit: "memory" });
  same(press("mm").state, initialKeys());
  same(press(["m", k("m", { repeat: true })]).last, "consumed");
  same(press("mD").last, { cue: "D" }); // after m, D is slot D's letter
  same(press("md").last, { refuse: "Hot cues are A-H" }); // and d is no delete
  same(press("'D").last, { jump: "D" });
  const then = keymapOf(press("m").state);
  same(flat(then), ["Then:A-H", "Then:m", "Then:l", "Out:Esc"]);
  same(then.groups[0].items[1].label, "memory cue");
  const keys = flat(keymapOf(initialKeys()));
  for (const want of ["Cues:mm", "Cues:d", "Cues:dd", "Cues:dm", "Cues:dA-dH"]) same([want, keys.includes(want)], [want, true]);
});

Deno.test("d is a pending prefix like m: dd deletes your cues on the beat, dm your memory cue, dA to dH that hot cue", () => {
  same(press("d").last, "consumed");
  same(press("d").state, { count: "", pending: "d", help: false, grid: null, selection: null });
  same(pendingText(press("d").state), "d");
  same(press("dd").last, { cueEdit: "delete", target: "beat" });
  same(press("dm").last, { cueEdit: "delete", target: "memory" });
  for (const l of "ABCDEFGH") same(press("d" + l).last, { cueEdit: "delete", target: { hot: l } });
  // Lower case after d is no hot delete: dd and dm are the beat's and the memory cue's, the rest say the slots are capitals.
  for (const l of "abcefgh") same([l, press("d" + l).last, press("d" + l).state], [l, { refuse: "Hot cues are A-H" }, initialKeys()]);
  same(press("dd").last, { cueEdit: "delete", target: "beat" });
  for (const done of ["dd", "dm", "da"]) same(press(done).state, initialKeys());
  same(press("16dd").last, { cueEdit: "delete", target: "beat" }); // a count is ignored
  same(pendingText(press("16d").state), "d");
  same(press("Tdd").last, { cueEdit: "delete", target: "beat" }); // grid mode leaves d working
  same(press("dd").effects.length, 2);
});

Deno.test("d followed by something that is no target cancels and does nothing; Esc cancels; a held key does neither", () => {
  for (const key of ["i", "l", "z", "j", "5", "?", "+", " ", "'"]) {
    const out = press(["d", key]);
    same([key, out.last, out.state], [key, "consumed", initialKeys()]);
  }
  same(press(["d", k("Escape")]).state, initialKeys());
  same(press(["d", k("Escape")]).last, "consumed");
  same(press([k("d", { repeat: true })]).last, "consumed");
  same(press([k("d", { repeat: true })]).state, initialKeys());
  const held = press(["d", k("A", { repeat: true })]);
  same([held.last, held.state.pending], ["consumed", "d"]);
  same(press("'D").last, { jump: "D" });
  same(press("dm").last, { cueEdit: "delete", target: "memory" }); // m after d is no new prefix
});

Deno.test("keymap view: after d the keys that finish it, drawn from the keymap", () => {
  const then = keymapOf(press("d").state);
  same([then.mode, flat(then)], ["d", ["Then:dd", "Then:dm", "Then:dA-dH", "Then:dp", "Out:Esc"]]);
  same(then.groups[0].items.map((i) => i.label), ["delete on beat", "delete memory", "delete hot cue", "remove phrase"]);
  const shorts = new Set(KEYMAP.map((r) => r.short));
  same(then.groups[0].items.every((i) => shorts.has(i.label)), true);
});

Deno.test("a held m or slot letter sets nothing; Esc clears a pending m; m does not touch a jump's ' prefix", () => {
  same(press([k("m", { repeat: true })]).last, "consumed");
  same(press([k("m", { repeat: true })]).state, initialKeys());
  const held = press(["m", k("A", { repeat: true })]);
  same([held.last, held.state.pending], ["consumed", "m"]);
  same(press(["m", k("Escape")]).state, initialKeys());
  same(press("'m").last, "consumed"); // after ' the m is no mark: the jump is cancelled
  same(press("mA'A").effects.slice(-1), [{ jump: "A" }]);
});

Deno.test("the help lists m and says u and U undo and redo grid and cue edits in one history", () => {
  same(KEYMAP.find((r) => r.keys[0] === "m").effect, "cue");
  const text = (/** @type {string} */ key) => /** @type {string} */ (KEYMAP.find((r) => r.keys[0] === key)?.text);
  same(/grid and cue edits/.test(text("u")) && /grid and cue edits/.test(text("U")), true);
  same(/grid edits only|not cues/.test(text("u")), false);
  same(/cue undo comes later/.test(text("d")), false);
  same(KEYMAP.some((r) => r.keys[0] === "mm") && KEYMAP.some((r) => r.keys[0] === "dd") && KEYMAP.some((r) => r.keys[0] === "dm"), true);
  same(KEYMAP.find((r) => r.keys[0] === "d").effect, "delete");
});

Deno.test("the help names the hot cue slots as capitals A-H once, at ', and m and d refer to it; never a lower-case slot; it has ml", () => {
  const text = (/** @type {string} */ key) => /** @type {string} */ (KEYMAP.find((r) => r.keys[0] === key && !r.mode)?.text);
  same(text("'").startsWith("then A-H (capitals; lower case is no slot)"), true);
  same(KEYMAP.filter((r) => /capitals/.test(r.text)).map((r) => r.keys[0]), ["'"]);
  for (const key of ["m", "d"]) same([key, /a slot, as '/.test(text(key))], [key, true]);
  for (const r of KEYMAP) same([r.keys[0], /\ba to h\b|\bma\b|\bmh\b|'a\b/.test(r.text)], [r.keys[0], false]);
  same(/Like/.test(text("ml")), true);
});

Deno.test("Esc clears innermost first: a count or ', then the help, then it leaves", () => {
  const esc = k("Escape");
  let out = press(["1", esc]);
  same([out.last, out.state], ["consumed", initialKeys()]);
  out = press(["'", esc]);
  same([out.last, out.state], ["consumed", initialKeys()]);
  out = press(["?", "3", esc]); // the count first, the help stays
  same([out.last, out.state.help, out.state.count], ["consumed", true, ""]);
  out = press([esc], out.state); // then the help
  same([out.last, out.state.help], ["help", false]);
  out = press([esc], out.state); // then the editor
  same(out.last, "leave");
});

Deno.test("T is grid mode until Esc: h and l shift the grid 1 ms, counts multiply, R reverts, the cursor does not move", () => {
  const grid = press("T");
  same([grid.last, grid.state.grid, pendingText(grid.state)], ["consumed", "sticky", "GRID"]);
  same(press("h", grid.state).last, { grid: "nudge", dir: -1, step: 1, n: 1 });
  same(press("l", grid.state).last, { grid: "nudge", dir: 1, step: 1, n: 1 });
  same(press("10l", grid.state).last, { grid: "nudge", dir: 1, step: 1, n: 10 });
  same(press("R", grid.state).last, { grid: "revert" });
  const again = press("ll", grid.state); // sticky: still in grid mode after an action
  same([again.last, again.state.grid], [{ grid: "nudge", dir: 1, step: 1, n: 1 }, "sticky"]);
  same(pendingText(press("1", grid.state).state), "GRID 1");
  same(press("j", grid.state).last, { move: "beat", dir: -1, n: 1 }); // other keys are as ever
});

Deno.test("u undoes and U redoes the grid edit, in grid mode and out of it; a count means nothing to them", () => {
  const grid = press("T");
  same(press("u").last, { grid: "undo" });
  same(press("U").last, { grid: "redo" });
  same(press("u", grid.state).last, { grid: "undo" });
  same(press("U", grid.state).last, { grid: "redo" });
  same(press("3u").last, { grid: "undo" });
  same(press("tu").last, { grid: "undo" });
  same(press(["u", k("u", { repeat: true })]).last, "consumed"); // a held key does not undo again
  same(press("x").last, "none");
});

Deno.test("b and B in grid mode set the bar start and bar 1; outside it they do nothing", () => {
  const grid = press("T");
  same(press("b", grid.state).last, { grid: "bar" });
  same(press("B", grid.state).last, { grid: "phrase" });
  same(press("3b", grid.state).last, { grid: "bar" }); // a count means nothing to them
  const once = press("tb");
  same([once.last, once.state], [{ grid: "bar" }, initialKeys()]);
  same(press("B").last, "none");
  same(press("b").last, "none");
  same(press("tbB").last, "none"); // the shot is spent
  same(press(["T", k("b", { repeat: true })]).last, "consumed"); // a held key does not set it again
});

Deno.test("H and L in grid mode nudge the grid 10 ms (a count multiplies); outside it they are the memory cue jumps still", () => {
  const grid = press("T");
  same(press("H", grid.state).last, { grid: "nudge", dir: -1, step: 10, n: 1 });
  same(press("L", grid.state).last, { grid: "nudge", dir: 1, step: 10, n: 1 });
  same(press("5L", grid.state).last, { grid: "nudge", dir: 1, step: 10, n: 5 }); // 50 ms
  same(press("L").last, { move: "memory", dir: 1, n: 1 });
  same(press("H").last, { move: "memory", dir: -1, n: 1 });
  same(press("tL").last.grid, "nudge"); // one action, then the jump is back
  same(press("tLL").last, { move: "memory", dir: 1, n: 1 });
});

Deno.test("t is grid mode for exactly one action", () => {
  const once = press("t");
  same([once.last, once.state.grid, pendingText(once.state)], ["consumed", "once", "GRID"]);
  const done = press("5h", once.state);
  same([done.last, done.state], [{ grid: "nudge", dir: -1, step: 1, n: 5 }, initialKeys()]);
  same(press("lh", once.state).last, { move: "phrase", dir: -1, n: 1 }); // the second is no longer a grid key
});

Deno.test("a count typed before t or T carries into grid mode, like one typed after", () => {
  same(press("10tl").last, { grid: "nudge", dir: 1, step: 1, n: 10 });
  same(press("t10l").last, { grid: "nudge", dir: 1, step: 1, n: 10 });
  same(press("10Th").last, { grid: "nudge", dir: -1, step: 1, n: 10 });
  same(pendingText(press("10t").state), "GRID 10");
});

Deno.test("t is over after the next key, whether it was a grid key, ignored or a mark", () => {
  const x = press("tx"); // not the editor's key: nothing done, grid mode left
  same([x.last, x.state], ["none", initialKeys()]);
  const mark = press("t'");
  same([mark.last, mark.state.grid, mark.state.pending], ["consumed", null, "'"]); // the mark uses up the shot
  same(press("t'A").last, { jump: "A" });
  same(press("tll").effects[2], { move: "phrase", dir: 1, n: 1 }); // the second l is the phrase move again
});

Deno.test("outside grid mode h and l move the phrase and R does nothing", () => {
  same(press("h").last, { move: "phrase", dir: -1, n: 1 });
  same(press("l").last, { move: "phrase", dir: 1, n: 1 });
  same(press("R").last, "none");
});

Deno.test("Esc leaves grid mode first, then the editor as before", () => {
  const esc = k("Escape");
  let out = press(["T", esc]);
  same([out.last, out.state], ["consumed", initialKeys()]);
  out = press(["t", esc]);
  same([out.last, out.state], ["consumed", initialKeys()]);
  out = press(["T", "3", esc]); // the count first, grid mode stays
  same([out.state.count, out.state.grid], ["", "sticky"]);
  out = press(["?", "T", esc], initialKeys()); // grid mode before the help
  same([out.last, out.state.help, out.state.grid], ["consumed", true, null]);
  same(press([esc], out.state).last, "help");
  same(press([esc]).last, "leave");
});

Deno.test("a held h does not shift the grid again", () => {
  same(press(["T", k("h", { repeat: true })]).last, "consumed");
});

Deno.test("? toggles the help; the state says whether it shows", () => {
  const open = press("?");
  same([open.last, open.state.help], ["help", true]);
  const shut = press("?", open.state);
  same([shut.last, shut.state.help], ["help", false]);
});

Deno.test("+ = zoom in, - zooms out", () => {
  same(press("+").last, "zoom-in");
  same(press("=").last, "zoom-in");
  same(press("-").last, "zoom-out");
});

Deno.test("a held key repeats motions only: a repeated mark, count, zoom, ? or Esc does nothing", () => {
  same(press([k("j", { repeat: true })]).last, { move: "beat", dir: -1, n: 1 });
  same(press([k("K", { repeat: true })]).last, { move: "bar", dir: 1, n: 1 });
  for (const key of ["'", "5", "+", "?", "Escape"]) {
    const out = press([k(key, { repeat: true })]);
    same([key, out.last, out.state], [key, "consumed", initialKeys()]);
  }
  const held = press(["'", k("A", { repeat: true })]); // the mark letter held down: no jump
  same(held.last, "consumed");
  same(held.state.pending, "'");
  same(press([k("x", { repeat: true })]).last, "none"); // a key that is not ours stays its default
});

Deno.test("Ctrl, Alt and Meta keys are not the editor's", () => {
  for (const mods of [{ ctrl: true }, { alt: true }, { meta: true }]) same([mods, press([k("j", mods)]).last], [mods, "none"]);
});

/** A key pressed with the cursor's beat at `beat` ms (editorLogic beatAt; null without a grid). */
const at = (key, beat) => ({ key, beat });

Deno.test("v starts a selection at the cursor's beat; moves leave it set (the cursor's beat is its other end); v again starts a new one there", () => {
  let out = press([at("v", 2000)]);
  same([out.last, out.state.selection], ["select", { anchorMs: 2000 }]);
  out = press([at("k", 2500), at("K", 4500), at("J", 2500), at("j", 2000), at("j", 1500)], out.state);
  same([out.effects.map((e) => e.move), out.state.selection], [["beat", "bar", "bar", "beat", "beat"], { anchorMs: 2000 }]);
  out = press(["4", at("k", 1500), at("'", 3500), at("A", 3500)], out.state); // counts and jumps extend it too
  same([out.effects[1], out.effects[3], out.state.selection], [{ move: "beat", dir: 1, n: 4 }, { jump: "A" }, { anchorMs: 2000 }]);
  same(press([at("v", 1000)], out.state).state.selection, { anchorMs: 1000 });
  same(press([at("v", 2000), at("T", 2000), at("l", 2000)]).state.selection, { anchorMs: 2000 }); // a grid edit keeps it
});

Deno.test("without a grid there is no beat to select from: v is refused and nothing is selected", () => {
  const out = press(["3", at("v", null)]);
  same([out.last, out.state], [{ refuse: "No beat grid to select on" }, initialKeys()]);
});

Deno.test("Esc leaves a selection, after a count or prefix and before grid mode, the help and the editor", () => {
  const esc = k("Escape");
  let out = press(["?", "T", at("v", 2000), "3", esc]);
  same([out.last, out.state.selection, out.state.count], ["consumed", { anchorMs: 2000 }, ""]);
  out = press(["m", esc], out.state);
  same([out.last, out.state.selection, out.state.pending], ["consumed", { anchorMs: 2000 }, null]);
  out = press([esc], out.state);
  same([out.last, out.state.selection, out.state.grid, out.state.help], ["select", null, "sticky", true]);
  same(press([esc, esc, esc], out.state).effects, ["consumed", "help", "leave"]);
  same(press([at("v", 2000), k("v", { repeat: true })]).last, "consumed"); // a held v starts nothing new
});

Deno.test("mm on a selection saves it as a memory loop, mA to mH as a hot loop in that slot, either way round; the selection stays", () => {
  const sel = press([at("v", 1000), at("K", 3000)]).state;
  let out = press([at("m", 3000), at("m", 3000)], sel);
  same([out.last, out.state.selection], [{ cueEdit: "memory", loop: { fromMs: 1000, toMs: 3000 } }, { anchorMs: 1000 }]);
  out = press([at("m", 3000), at("A", 3000)], out.state); // mm then mA: both work on the one selection
  same([out.last, out.state.selection], [{ cue: "A", loop: { fromMs: 1000, toMs: 3000 } }, { anchorMs: 1000 }]);
  same(press([at("m", 500), at("H", 500)], sel).last, { cue: "H", loop: { fromMs: 500, toMs: 1000 } }); // the cursor went back past the anchor
});

Deno.test("a selection of no beats is refused as a loop, never made one beat; without a selection mm and mA set point cues as before", () => {
  const sel = press([at("v", 2000)]).state;
  for (const keys of [[at("m", 2000), at("m", 2000)], [at("m", 2000), at("C", 2000)]]) {
    const out = press(keys, sel);
    same([out.last, out.state.selection], [{ refuse: "A loop needs at least one beat" }, { anchorMs: 2000 }]);
  }
  same([press([at("m", 2000), at("m", 2000)]).last, press([at("m", 2000), at("B", 2000)]).last], [{ cueEdit: "memory" }, { cue: "B" }]);
  same(press([at("m", 2000), at("m", 2000)], press([k("Escape")], sel).state).last, { cueEdit: "memory" }); // Esc left the selection
});

Deno.test("the keymap has v, says Esc leaves a selection, and has no <n>o", () => {
  const row = KEYMAP.find((r) => r.keys[0] === "v");
  same([row.effect, row.group, row.short], ["select", "Cues", "select"]);
  same(/selection/.test(KEYMAP.find((r) => r.keys[0] === "Esc").text), true);
  same(KEYMAP.some((r) => r.keys.includes("o")), false);
  same(flat(keymapOf(initialKeys())).includes("Cues:v"), true);
  const text = (/** @type {string} */ key) => KEYMAP.filter((r) => r.keys[0] === key && !r.mode).map((r) => r.text).join();
  same([/memory loop/.test(text("mm")), /hot loop/.test(text("m")), /loop/.test(text("dm")), /loop/.test(text("dA")), /loop/.test(text("H")), /loop/.test(text("L"))], [true, true, true, true, true, true]);
});

Deno.test("AltGr symbols are typed characters: ' and ? work, [ ] { } \\ | ~ and backtick do nothing", () => {
  const altGr = { ctrlKey: true, altKey: true, getModifierState: () => true };
  same(editorKey(initialKeys(), keyOf({ key: "?", ...altGr })).effect, "help");
  const typed = keyOf({ key: "'", ...altGr });
  same([typed.ctrl, typed.alt], [false, false]);
  for (const key of ["[", "]", "{", "}", "\\", "|", "~", "`"]) same([key, press(key).last], [key, "none"]);
  same(keyOf({ key: "j", ctrlKey: true, altKey: false, getModifierState: () => false }).ctrl, true);
});

Deno.test("Caps Lock does not change a letter: the case follows Shift", () => {
  same(editorKey(initialKeys(), keyOf({ key: "J", shiftKey: false })).effect, { move: "beat", dir: -1, n: 1 }); // Caps Lock: J typed as j
  same(editorKey(initialKeys(), keyOf({ key: "j", shiftKey: true })).effect, { move: "bar", dir: -1, n: 1 });
  same(editorKey(initialKeys(), keyOf({ key: "K", shiftKey: true })).effect, { move: "bar", dir: 1, n: 1 });
});

Deno.test("every key of the keymap, pressed, gives the effect of its row; none is an AltGr symbol of a Swedish layout", () => {
  for (const row of KEYMAP.filter((r) => r.effect)) {
    for (const key of row.keys) {
      same([key, /[[\]{}\\|~`]/.test(key)], [key, false]);
      const out = editorKey(row.mode === "grid" ? { ...initialKeys(), grid: "sticky" } : initialKeys(), { key, beat: 0 });
      const prefix = { cue: "m", delete: "d", place: "p" }[row.effect]; // a prefix key waits for its letter
      const expected = prefix ?? (typeof row.effect === "string" || !("dir" in row.effect) ? row.effect : { ...row.effect, n: 1 });
      same([key, prefix ? out.state.pending : out.effect], [key, expected]);
    }
  }
});

/* ------------------------------------------------------------ the transport keys, the deck's too (#250 F4) */

/** A key with the deck's step size n (8 unless said). */
const t = (key, mods = {}) => ({ key, step: 8, ...mods });

Deno.test("ArrowRight and ArrowLeft move n beats, the deck's step size; a count multiplies it", () => {
  same(press([t("ArrowRight")]).last, { move: "beat", dir: 1, n: 8 });
  same(press([t("ArrowLeft", { step: 16 })]).last, { move: "beat", dir: -1, n: 16 });
  same(press(["3", t("ArrowRight", { step: 4 })]).last, { move: "beat", dir: 1, n: 12 });
  same(press([t("ArrowRight", { repeat: true })]).last, { move: "beat", dir: 1, n: 8 }); // held, it repeats like any move
});

Deno.test("Shift+ArrowLeft moves a bar and PageDown a phrase, as J and l do; a count multiplies them", () => {
  same(press([t("ArrowLeft", { shift: true })]).last, press("J").last);
  same(press([t("ArrowRight", { shift: true })]).last, { move: "bar", dir: 1, n: 1 });
  same(press([t("PageDown")]).last, press("l").last);
  same(press([t("PageUp")]).last, { move: "phrase", dir: -1, n: 1 });
  same(press(["2", t("PageDown")]).last, { move: "phrase", dir: 1, n: 2 });
});

Deno.test(", and . cycle the step size from the deck's, wrapping round; a count is ignored", () => {
  same([press([t(",")]).last, press([t(".")]).last], [{ stepSize: 4 }, { stepSize: 16 }]);
  same([press([t(".", { step: 32 })]).last, press([t(",", { step: 1 })]).last], [{ stepSize: 1 }, { stepSize: 32 }]);
  same(press(["5", t(".")]).state, initialKeys());
  same(press([t(".", { repeat: true })]).last, "consumed"); // held, it changes n once
});

Deno.test("an arrow on a focused button still moves; on a focused select (or field) it, and PageDown, stay the select's", () => {
  same(press([t("ArrowRight", { control: true })]).last, { move: "beat", dir: 1, n: 8 });
  for (const key of ["ArrowRight", "ArrowLeft", "PageDown", "PageUp"]) same([key, press([t(key, { control: true, field: true })]).last], [key, "none"]);
  same(press([t("ArrowLeft", { control: true, field: true, shift: true })]).last, "none");
  // keyOf tells a select from a button by the element the key went to.
  const at = (/** @type {string} */ tag) => ({ closest: (/** @type {string} */ sel) => (sel.split(",").includes(tag) ? {} : null) });
  same([keyOf({ key: "ArrowRight", target: at("select") }).field, keyOf({ key: "ArrowRight", target: at("button") }).field], [true, false]);
});

Deno.test("the help lists each shared row once, from transportKeys.js, and the keymap shows them in Move and Cues", () => {
  for (const row of TRANSPORT) {
    same([row.label, KEYMAP.filter((r) => r === row).length], [row.label, 1]);
    for (const key of row.keys) same([key, KEYMAP.filter((r) => r.keys.includes(key)).length], [key, 1]);
  }
  const keys = flat(keymapOf(initialKeys()));
  for (const want of ["Move:←/→", "Move:Shift+←/→", "Move:PgUp/PgDn", "Move:, .", "Cues:'"]) same([want, keys.includes(want)], [want, true]);
});

Deno.test("y makes rekordbox's cues yours and Y asks to go back to them, in and out of grid mode, a count ignored; the keymap lists both", () => {
  same([press("y").last, press("3y").last, press("Ty").last], [{ cueEdit: "adopt" }, { cueEdit: "adopt" }, { cueEdit: "adopt" }]);
  same([press("Y").last, press("tY").last, press("3Y").state], ["cues-revert", "cues-revert", initialKeys()]);
  const cues = flat(keymapOf(initialKeys())).filter((e) => e.startsWith("Cues:"));
  same([cues.includes("Cues:y"), cues.includes("Cues:Y"), flat(keymapOf(press("T").state)).includes("Cues:Y")], [true, true, true]);
  // No other row takes them, nor a shared transport row.
  same(KEYMAP.filter((r) => r.keys.includes("y") || r.keys.includes("Y")).length, 2);
  same(TRANSPORT.some((r) => r.keys.includes("y") || r.keys.includes("Y")), false);
});

/* ------------------------------------------------------------ your own phrases (#305 S1, Ludwig 1854, 1855, 1858) */

Deno.test("p then a type's letter places a phrase of that type on the cursor's bar; any other key cancels; a count is ignored", () => {
  const kinds = { i: "intro", u: "buildup", k: "breakdown", d: "drop", m: "main", b: "break", o: "outro" };
  for (const [letter, kind] of Object.entries(kinds)) same([letter, press("p" + letter).last], [letter, { sections: "place", kind }]);
  same([press("p").last, press("p").state.pending], ["consumed", "p"]);
  same([press("4pd").last, press("4pd").state], [{ sections: "place", kind: "drop" }, initialKeys()]);
  for (const other of ["x", "D", "j", "p"]) same([other, press("p" + other).last, press("p" + other).state.pending], [other, "consumed", null]);
  same(press([k("p"), k("Escape")]).state, initialKeys());
  // Grid mode leaves p to the phrases: bar 1 is B there.
  same([press("Tpd").last, press("Tpd").state.grid], [{ sections: "place", kind: "drop" }, "sticky"]);
  same(pendingText(press("p").state), "p");
});

Deno.test("dp removes the start of the cursor's phrase; d's other targets stay", () => {
  same(press("dp").last, { sections: "remove" });
  same(press("3dp").last, { sections: "remove" });
  same(press("dd").last, { cueEdit: "delete", target: "beat" });
});

Deno.test("> and < move the next phrase start after the cursor by a bar; a count multiplies; they work in grid mode too", () => {
  same(press(">").last, { sections: "tail", dir: 1, n: 1 });
  same(press("<").last, { sections: "tail", dir: -1, n: 1 });
  same(press("4>").last, { sections: "tail", dir: 1, n: 4 });
  same(press("12<").last, { sections: "tail", dir: -1, n: 12 });
  same([press("T4>").last, press("T4>").state.grid], [{ sections: "tail", dir: 1, n: 4 }, "sticky"]);
  same([press("t<").last, press("t<").state.grid], [{ sections: "tail", dir: -1, n: 1 }, null]);
  same(press("4T>").last, { sections: "tail", dir: 1, n: 4 });
  same(editorKey(initialKeys(), keyOf({ key: ">", shiftKey: true, ctrlKey: true, altKey: true, getModifierState: () => true })).effect, { sections: "tail", dir: 1, n: 1 });
  same(editorKey(initialKeys(), { key: ">", repeat: true }).effect, "consumed");
});

Deno.test("grid mode's B makes the cursor's beat beat 1, paired with b; it never says phrase, and B outside grid mode does nothing", () => {
  const grid = { ...initialKeys(), grid: "sticky" };
  same([editorKey(grid, { key: "B" }).effect, editorKey(grid, { key: "b" }).effect], [{ grid: "phrase" }, { grid: "bar" }]);
  same(press("B").last, "none");
  const rows = KEYMAP.filter((r) => r.mode === "grid");
  const at = (key) => rows.findIndex((r) => r.keys[0] === key);
  same([at("B") === at("b") + 1, rows[at("B")].text, rows[at("B")].label, /phrase/i.test(rows[at("B")].text + rows[at("B")].short)], [true, "Bar 1 here: the cursor's beat becomes beat 1", "B (grid mode)", false]);
  same(rows.some((r) => r.keys.includes("p")), false);
  // B was free in grid mode, and is a plain letter on a Nordic layout.
  same(KEYMAP.filter((r) => r.keys.includes("B")).length, 1);
});

Deno.test("the help and the keymap list the phrase keys in their own group, in both modes; after p the types' letters", () => {
  const rows = KEYMAP.filter((r) => r.group === "Phrases");
  same(rows.map((r) => r.keys[0]), ["p", "dp", ">", "<"]);
  const text = (/** @type {string} */ key) => /** @type {string} */ (rows.find((r) => r.keys[0] === key)?.text);
  for (const name of ["Intro", "Buildup", "Breakdown", "Drop", "Main", "Break", "Outro"]) same([name, text("p").includes(name)], [name, true]);
  same([/next start or the track's end/.test(text("p")), /16-bar lines/.test(text("p")), /changes its type/.test(text("p"))], [true, true, true]);
  same([/next phrase start after the cursor/.test(text(">")), /later/.test(text(">")), /4>/.test(text(">")), /earlier/.test(text("<"))], [true, true, true, true]);
  for (const mode of ["", "T"]) {
    const keys = flat(keymapOf(press(mode).state));
    for (const want of ["Phrases:p", "Phrases:>", "Phrases:<"]) same([mode, want, keys.includes(want)], [mode, want, true]);
  }
  const after = keymapOf(press("p").state);
  same([after.mode, flat(after)], ["p", ["Then:i", "Then:u", "Then:k", "Then:d", "Then:m", "Then:b", "Then:o", "Out:Esc"]]);
  same(after.groups[0].items.map((i) => i.label), ["Intro", "Buildup", "Breakdown", "Drop", "Main", "Break", "Outro"]);
  same(flat(keymapOf(press("d").state)).includes("Then:dp"), true);
  same(TRANSPORT.some((r) => r.keys.some((key) => [">", "<", "p", "B"].includes(key))), false);
});

Deno.test("h, l, PgUp and PgDn walk the 16-bar guides and say so: the phrases are your starts, not the lines (Ludwig 1854)", () => {
  const row = (key) => KEYMAP.find((r) => r.keys[0] === key && !r.mode);
  same([row("h").text, row("l").text, row("h").short, row("l").short], ["16 bars back", "16 bars forward (to the next guide)", "16 bars back", "16 bars fwd"]);
  same([row("h").effect, row("l").effect], [{ move: "phrase", dir: -1 }, { move: "phrase", dir: 1 }]); // the same move
  const pages = TRANSPORT.find((r) => r.keys[0] === "PageUp");
  same([pages.text, pages.short], ["16 bars back or forward, to the guides (h l)", "16 bars"]);
  for (const r of [...KEYMAP, ...TRANSPORT].filter((r) => r.group === "Move")) same([r.keys[0], /phrase/i.test(r.text + r.short)], [r.keys[0], false]);
});
