// The filters sheet (#262 S5.3b): a view's filters edited as a draft, drawn as a modal by the overlay
// layer (overlays.ts, a sheet under every confirm and menu). narrow.js opens it from a bar's Filters
// button and runs its effects: Show results gives the draft to narrow.js, which keeps it per view key
// (the persistence and its migration stay there) and asks the view again; Reset empties the draft only;
// Esc, the scrim and Close leave the applied filters as they were. The keys, the reach a key covers
// (the server says which), and what the cursor's neighbours resolved to come in as messages from
// narrow.js, so the view is drawn from the state alone. A draft the page's filters change under is kept
// as it is: what Show results applies is what the sheet shows.
import type { Step } from "./ui/app.js";
import { type View, viewsOf } from "./ui/view.js";
import type { Action as LayerAction } from "./overlays.ts";
import { BPM_DEFAULT_TOLERANCE, BPM_PRESETS, bpmFromCursor, emptyFilters, filterReach, FROM_CURSOR, keyFilter, keyFromCursor, markLabel, RANGES } from "./logic.js";
import { chooseSteps, cursorSettings, fixedSettings, keyPreview, SIDES, sideOf } from "./relativeLogic.js";
import { glyph } from "./listViews.js";
import { ADDED, type Filters, type Sides } from "./narrowBar.ts";
import type { ApiResolved } from "../../types/api.d.ts";

/** A key of the wheel, as GET /api/keys gives it, with its name as the notation shows it. */
export interface WheelKey {
  readonly note: string;
  readonly mode: string;
  readonly camelot: string;
  readonly name: string;
}

export interface State {
  /** The view whose filters the draft is of. */
  readonly key: string;
  /** Whether the tempo and the key may take their centre from the playlist cursor (the workbench library). */
  readonly relative: boolean;
  readonly draft: Filters;
  /** The wheel, in the server's order: the minor row, then the major row. */
  readonly keys: readonly WheelKey[];
  readonly keysFailed: boolean;
  /** The marks to filter by: "" (any), the heart, then the named ones. */
  readonly marks: readonly string[];
  /** Which keys a reach includes, as the server said: key query -> camelot names. */
  readonly reach: ReadonlyMap<string, ReadonlySet<string>>;
  /** What the cursor's neighbours resolved to at the view's last answer, and the neighbours. */
  readonly resolved: ApiResolved | null;
  readonly sides: Sides;
  /** The Around field takes the focus when this token is new: at the open, and after Replace. */
  readonly focus: string;
}

/** A text field of the draft: the tempo's centre and tolerance, and each range's ends. */
export type Field = "bc" | "bt" | (typeof RANGES)[number]["lo"] | (typeof RANGES)[number]["hi"];

export type Msg =
  | { readonly type: "field"; readonly field: Field; readonly value: string }
  | { readonly type: "mode"; readonly dimension: "bpm" | "key"; readonly cursor: boolean }
  | { readonly type: "side"; readonly side: string }
  | { readonly type: "unit"; readonly unit: string }
  /** A tempo preset: on, or off when it is the one on. */
  | { readonly type: "preset"; readonly bc: string; readonly bt: string }
  /** The saved range goes, and the Around field takes the focus. */
  | { readonly type: "replace" }
  | { readonly type: "jump" }
  | { readonly type: "steps"; readonly steps: number }
  | { readonly type: "shape"; readonly shape: string }
  /** A key of the wheel: on, or off when it is the one on. */
  | { readonly type: "key"; readonly value: string }
  | { readonly type: "added"; readonly value: string }
  | { readonly type: "mark"; readonly value: string }
  | { readonly type: "unanalysed"; readonly on: boolean }
  | { readonly type: "reset" }
  | { readonly type: "apply" }
  | { readonly type: "close" }
  /** From narrow.js: the keys asked of the server, or their failure. */
  | { readonly type: "keys"; readonly keys: readonly WheelKey[]; readonly failed: boolean }
  /** From narrow.js: the keys the reach `query` includes. */
  | { readonly type: "reach"; readonly query: string; readonly included: readonly string[] }
  /** From narrow.js: the view's newest answer resolved the cursor's neighbours to this. */
  | { readonly type: "resolved"; readonly resolved: ApiResolved | null; readonly sides: Sides };

export type Effect =
  /** Keep `f` as the filters of the view `key`, and ask it again. */
  | { readonly type: "apply"; readonly key: string; readonly f: Filters }
  /** Ask which keys the reach `query` includes. */
  | { readonly type: "reach"; readonly query: string };

/** What the sheet opens with, beside the draft: narrow.js reads it when the Filters button is pressed. */
export type Opening = Omit<State, "reach" | "focus"> & { readonly opened: number };

/** The key the wheel's preview is of, and the reach query it asks for, if any. */
function wheel(s: State) {
  const keyCursor = s.relative && keyFromCursor(s.draft);
  const preview = keyCursor ? keyPreview(s.draft, s.resolved, s.sides) : null;
  const d = s.draft;
  const query: string | null = preview ? preview.query : d.key && !keyCursor && (d.steps || d.jump) ? filterReach(d) : null;
  return { keyCursor, preview, query };
}

/** `s`, and the reach to ask for when the wheel needs one it doesn't have. */
function settled(s: State): Step<State, Effect> {
  const { query } = wheel(s);
  return { state: s, effects: query && !s.reach.has(query) ? [{ type: "reach", query }] : [] };
}

export function init(o: Opening): Step<State, Effect> {
  const { opened, ...rest } = o;
  return settled({ ...rest, reach: new Map(), focus: o.key + ":" + opened + ":0" });
}

const drafted = (s: State, change: (d: Record<string, unknown>) => void): Step<State, Effect> => {
  const d: Record<string, unknown> = { ...s.draft };
  change(d);
  return settled({ ...s, draft: d });
};

/** What is typed in `field`, as the draft keeps it: digits within a range's cap; a tempo as a decimal. */
function typed(field: Field, value: string): string {
  const range = RANGES.find((r) => r.lo === field || r.hi === field);
  if (!range) return value.replace(/[^\d.]/g, "");
  const n = value.replace(/\D/g, "");
  return range.cap ? (+n ? String(Math.min(range.cap, +n)) : "") : n;
}

export function update(s: State, m: Msg): Step<State | null, Effect> {
  switch (m.type) {
    case "field":
      return drafted(s, (d) => {
        d[m.field] = typed(m.field, m.value);
        if (m.field === "bc" || m.field === "bt") d.braw = ""; // typing a centre replaces the saved range
      });
    case "mode":
      // A toggle, not a removal: Fixed keeps the centre typed or picked before.
      return drafted(s, (d) => (m.cursor ? cursorSettings(d, m.dimension) : fixedSettings(d, m.dimension)));
    case "side":
      return drafted(s, (d) => (d.side = m.side));
    case "unit":
      return drafted(s, (d) => (d.bu = m.unit));
    case "preset": {
      const on = presetOn(s.draft, m);
      return drafted(s, (d) => Object.assign(d, { bc: on ? "" : m.bc, bt: on ? BPM_DEFAULT_TOLERANCE : m.bt, bu: "bpm", braw: "" }));
    }
    case "replace": {
      const step = drafted(s, (d) => (d.braw = ""));
      return { ...step, state: { ...step.state, focus: nextFocus(s.focus) } };
    }
    case "jump":
      return drafted(s, (d) => (d.jump = !d.jump));
    case "steps":
      return drafted(s, (d) => chooseSteps(d, m.steps));
    case "shape":
      return drafted(s, (d) => (d.shape = m.shape));
    case "key":
      return drafted(s, (d) => (d.key = d.key === m.value ? "" : m.value));
    case "added":
      return drafted(s, (d) => (d.added = m.value));
    case "mark":
      return drafted(s, (d) => (d.mark = m.value));
    case "unanalysed":
      return drafted(s, (d) => (d.unanalysed = m.on));
    case "reset":
      return settled({ ...s, draft: emptyFilters() });
    case "apply":
      return { state: null, effects: [{ type: "apply", key: s.key, f: s.draft }] };
    case "close":
      return { state: null, effects: [] };
    case "keys":
      return settled({ ...s, keys: m.keys, keysFailed: m.failed });
    case "reach": {
      const reach = new Map(s.reach);
      reach.set(m.query, new Set(m.included));
      return settled({ ...s, reach });
    }
    case "resolved":
      return settled({ ...s, resolved: m.resolved, sides: m.sides });
  }
}

const presetOn = (d: Filters, p: { readonly bc: string; readonly bt: string }) => d.bc === p.bc && d.bt === p.bt && d.bu === "bpm";

/** The focus token after `token` ("<key>:<opened>:<n>"): a new one, so the field asks for the focus again. */
const nextFocus = (token: string) => token.replace(/\d+$/, (n) => String(+n + 1));

/* ------------------------------------------------------------ view */

const v = viewsOf<LayerAction>();
type Lift = (msg: Msg) => LayerAction;

/**
 * utsikt's text field takes no `inputmode` or `maxlength`; the sheet's number fields had both (a number pad
 * on a phone, and the length the server reads). The renderer writes them as any attribute. A possible utsikt ask.
 */
const numberPad = (mode: "decimal" | "numeric", max: number) => ({ inputmode: mode, maxlength: String(max) }) as Record<never, never>;

/** A labelled number field of the draft. */
function numberField(lift: Lift, s: State, field: Field, label: string, placeholder: string, mode: "decimal" | "numeric", max: number, focus?: string) {
  const id = "f-" + field;
  return v(
    "label",
    { class: "field", for: id },
    label,
    v("input", {
      id,
      class: "num",
      name: field,
      value: String(s.draft[field] ?? ""),
      placeholder,
      ...numberPad(mode, max),
      ...(focus ? { focus: { when: focus } } : {}),
      on: { input: (e) => lift({ type: "field", field, value: e.currentTarget.value }) },
    }),
  );
}

/** A segmented group `id` of `choices` ([value, label]); `on` says which is pressed. */
function seg(id: string, label: string, choices: readonly (readonly [string, string])[], on: (value: string) => boolean, msg: (value: string) => Msg, lift: Lift, disabled = false) {
  return v(
    "div",
    { class: "seg", role: "group", "aria-label": label, id },
    choices.map(([value, text]) =>
      v("button", {
        type: "button",
        key: value,
        "aria-pressed": String(on(value)) as "true" | "false",
        disabled: disabled ? "disabled" : "enabled",
        "data-value": value,
        on: { click: lift(msg(value)) },
      }, text)
    ),
  );
}

/** A chip that is pressed when `on`. */
const chip = (lift: Lift, text: View<LayerAction>[], on: boolean, msg: Msg, attrs: Record<`data-${string}`, string> & { "aria-label"?: string; disabled?: "disabled" | "enabled" } = {}) =>
  v("button", { type: "button", class: "chip", "aria-pressed": String(on) as "true" | "false", ...attrs, on: { click: lift(msg) } }, text);

const MODES = [["fixed", "Fixed"], [FROM_CURSOR, "From cursor"]] as const;
const STEPS = [["0", "Off"], ["1", "1"], ["2", "2"], ["3", "3"]] as const;
const SHAPES = [["straight", "Straight"], ["any", "Any path"]] as const;
const UNITS = [["bpm", "BPM"], ["%", "%"]] as const;

/** The Fixed / From cursor choice of `dimension`, in the workbench library only (ADR-062 section 3.8). */
const modeSeg = (lift: Lift, s: State, id: string, label: string, dimension: "bpm" | "key", cursor: boolean) =>
  s.relative ? v("div", { class: "f-gap" }, seg(id, label, MODES, (m) => (m === FROM_CURSOR) === cursor, (m) => ({ type: "mode", dimension, cursor: m === FROM_CURSOR }), lift)) : null;

/** A group of the sheet under its heading. */
const group = (heading: string, id: string | null, ...kids: (View<LayerAction> | null)[]) =>
  v("div", { class: "fgroup", ...(id ? { role: "group" as const, "aria-labelledby": id } : {}) }, v("span", { class: "kicker", ...(id ? { id } : {}) }, heading), ...kids);

function tempo(lift: Lift, s: State, bpmCursor: boolean) {
  const d = s.draft;
  return group(
    "Tempo · BPM",
    "f-bpm-h",
    modeSeg(lift, s, "f-bmode", "Tempo centre", "bpm", bpmCursor),
    d.braw && !bpmCursor
      ? v("div", { id: "f-braw", class: "hint" }, v("span", {}, "Saved range " + d.braw + " BPM is still applied. "), v("button", { type: "button", class: "btn ghost", on: { click: lift({ type: "replace" }) } }, "Replace"))
      : null,
    v(
      "div",
      { class: "range2" },
      // From cursor has no centre to type or pick: the neighbours of the cursor give it.
      bpmCursor ? null : numberField(lift, s, "bc", "Around", "122", "decimal", 6, s.focus),
      bpmCursor ? null : v("span", { class: "num pm" }, "±"),
      numberField(lift, s, "bt", "Tolerance", "5", "decimal", 5),
    ),
    v("div", { class: "f-gap" }, seg("f-bu", "Tolerance unit", UNITS, (u) => u === d.bu, (unit) => ({ type: "unit", unit }), lift)),
    bpmCursor ? null : v(
      "div",
      { class: "chips f-gap", id: "f-bpm-presets" },
      BPM_PRESETS.map(({ name, bc, bt }) => chip(lift, [name + " ", v("span", { class: "num" }, bc + " ±" + bt)], presetOn(d, { bc, bt }), { type: "preset", bc, bt })),
    ),
  );
}

function energy(lift: Lift, s: State) {
  return RANGES.map(({ lo, hi, floor, ceil }) =>
    group("Energy · " + floor + "–" + ceil, "f-energy-h", v(
      "div",
      { class: "range2" },
      numberField(lift, s, lo, "From", floor, "numeric", 2),
      v("span", { class: "num pm" }, "—"),
      numberField(lift, s, hi, "To", ceil, "numeric", 2),
    ))
  );
}

function key(lift: Lift, s: State, keyCursor: boolean) {
  const d = s.draft;
  const { preview, query } = wheel(s);
  const included = query ? s.reach.get(query) : undefined;
  return group(
    "Key",
    null,
    modeSeg(lift, s, "f-kmode", "Key centre", "key", keyCursor),
    v(
      "div",
      { class: "keys", id: "f-keys" },
      s.keysFailed ? v("span", { class: "hint" }, "Keys unavailable") : null,
      preview?.note ? v("span", { class: "hint" }, preview.note) : null,
      s.keys.map((k) => {
        // What the filter stores and matchQuery turns into the key query, whatever is shown.
        const value = keyFilter(k.note, k.mode);
        return chip(lift, [k.name], d.key === value, { type: "key", value }, {
          "aria-label": k.name,
          "data-included": String(!!included && included.has(k.camelot)),
          "data-centre": String(!!preview && preview.centres.includes(k.camelot)),
          // From cursor the wheel only shows; the neighbours' keys are the centres.
          disabled: keyCursor ? "disabled" : "enabled",
        });
      }),
    ),
    v("span", { class: "kicker f-gap" }, "Keys that mix well · steps"),
    seg("f-steps", "Steps", STEPS, (n) => Number(n) === d.steps, (n) => ({ type: "steps", steps: Number(n) }), lift),
    // The shapes are the same keys at one step.
    v("div", { class: "f-gap" }, seg("f-shape", "Shape", SHAPES, (x) => x === d.shape, (shape) => ({ type: "shape", shape }), lift, d.steps < 2)),
    v(
      "div",
      { class: "chips f-gap" },
      chip(lift, ["+ Power jump"], !!d.jump, { type: "jump" }, { "data-jump": "" }),
      v("span", { class: "hint" }, "Also seven steps up the wheel: one semitone higher"),
    ),
  );
}

const chipGroup = (heading: string, id: string, kids: View<LayerAction>[]) => group(heading, null, v("div", { class: "chips", id }, kids));

export function view(s: State, lift: Lift): View<LayerAction>[] {
  const d = s.draft;
  const bpmCursor = s.relative && bpmFromCursor(d);
  const keyCursor = s.relative && keyFromCursor(d);
  const close = lift({ type: "close" });
  return [
    v("div", { class: "sheet-scrim", on: { click: close } }),
    v(
      "div",
      { id: "fsheet", class: "sheet", role: "dialog", "aria-modal": "true", "aria-labelledby": "f-h" },
      v("div", { class: "grab", "aria-hidden": "true" }),
      v(
        "header",
        {},
        v("h2", { id: "f-h" }, "Filters"),
        v("button", { type: "button", class: "icon-btn", "aria-label": "Close", "data-close-filters": "", on: { click: close } }, glyph<LayerAction>("close", "i")),
      ),
      v(
        "div",
        { class: "q-scroll" },
        // Which neighbour of the cursor counts, when any dimension takes its centre from it (#214).
        bpmCursor || keyCursor
          ? v(
            "div",
            { id: "f-side-group", role: "group", "aria-labelledby": "f-side-h" },
            v("div", { class: "kicker f-gap", id: "f-side-h" }, "Neighbours"),
            seg("f-side", "Neighbours", SIDES, (x) => x === sideOf(d), (side) => ({ type: "side", side }), lift),
          )
          : null,
        tempo(lift, s, bpmCursor),
        energy(lift, s),
        key(lift, s, keyCursor),
        chipGroup("Added", "f-added", ADDED.map(([value, label]) => chip(lift, [label], d.added === value, { type: "added", value }))),
        chipGroup("Mark", "f-mark", s.marks.map((m) => chip(lift, [m ? markLabel(m) : "Any"], d.mark === m, { type: "mark", value: m }))),
        chipGroup("Analysis", "f-unanalysed", ([[false, "Any"], [true, "Unanalysed (no beat grid)"]] as const).map(([on, label]) => chip(lift, [label], !!d.unanalysed === on, { type: "unanalysed", on }))),
      ),
      v(
        "div",
        { class: "foot" },
        v("button", { type: "button", class: "btn ghost", id: "f-reset", on: { click: lift({ type: "reset" }) } }, "Reset"),
        v("button", { type: "button", class: "btn primary", id: "f-apply", on: { click: lift({ type: "apply" }) } }, "Show results"),
      ),
    ),
  ];
}
