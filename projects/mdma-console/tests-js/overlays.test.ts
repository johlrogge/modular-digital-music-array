/// <reference lib="deno.ns" />
// Deno.test's types; deno.json leaves deno.ns out so browser code can't use Deno
// The confirm dialogs and the action menu on utsikt's overlay stack: the overlay layer's loop, run
// against an in-memory DOM and a schedule that draws when the test says so.
import { FakeElement } from "./ui/dom.ts";
import { Browser, type El } from "./fakeBrowser.ts";
import { assertEquals } from "./fakeNode.ts";
import { type Action, type Ask, type Effect, type Entry, escape, INIT, type MenuAsk, overlaysLayer, type SheetAsk, type State, update } from "../static/js/overlays.ts";
import { viewsOf } from "../static/js/ui/view.ts";
import { handFrames } from "./handFrames.ts";

function layer() {
  const doc = new Browser();
  const root = doc.createElement("div");
  const page = doc.createElement("div");
  doc.body.insertBefore(page, null);
  doc.body.insertBefore(root, null);
  const opener = doc.createElement("button");
  page.insertBefore(opener, null);
  const draws: (() => void)[] = [];
  const reported: unknown[] = [];
  const log: string[] = [];
  // The page's watchers: the test says when the page changed, as a MutationObserver would.
  const watchers = new Set<() => void>();
  const watch = (changed: () => void) => {
    watchers.add(changed);
    return () => void watchers.delete(changed);
  };
  const changed = () => [...watchers].forEach((w) => w());
  const shim = overlaysLayer(root, { doc, body: doc.body, frames: handFrames(doc, (d) => draws.push(d)), report: (e) => reported.push(e), watch });
  const draw = () => draws.splice(0).forEach((d) => d());
  // The page behind: the opener's own Esc handler, and one on the document as the player's.
  opener.addEventListener("keydown", (e) => log.push("page heard " + (e as KeyboardEvent).key));
  doc.addEventListener("keydown", (e) => log.push("document heard " + (e as KeyboardEvent).key));
  /** Esc, pressed where the focus is. */
  const esc = () => doc.press("Escape");
  /** A confirm asked from `opener` (default: the page's button), drawn. */
  const ask = (title: string, from: FakeElement | null = opener) => {
    if (from) from.focus();
    shim.ask({
      title,
      text: title + "?",
      ok: "OK " + title,
      destructive: true,
      yes: () => log.push("yes " + title),
      no: () => log.push("no " + title),
      back: from ? { opener: from as unknown as HTMLElement, home: null } : null,
    });
    draw();
  };
  const dialogs = () => root.all("div").filter((d) => d.getAttribute("role") === "alertdialog");
  const button = (text: string) => root.all("button").find((b) => b.text === text)!;
  const focused = () => (doc.activeElement instanceof FakeElement ? doc.activeElement.text : null);
  /** A menu of `entries` opened from `from` (default: the page's button), drawn; the focus goes back to `home` when it has one. */
  const menu = (
    title: string,
    entries: Entry[],
    from: El = opener,
    home: El | null = null,
    follow: () => El | null = () => (from.isConnected ? from : null),
  ) => {
    shim.menu({
      head: [title, "by someone"],
      entries,
      onClose: () => log.push("closed " + title),
      back: { opener: from, home: home ? () => home : null },
      anchor: from,
      follow,
    });
    draw();
  };
  /** A menu item that logs its label, and whether the focus was on `home` when it ran. */
  const item = (label: string, more: Partial<Exclude<Entry, "-">> = {}, home: El | null = null): Entry => ({
    icon: "play",
    label,
    fn: () => log.push("ran " + label + (home && doc.activeElement === home ? " from home" : "")),
    cls: null,
    disabled: false,
    busy: false,
    ...more,
  });
  const menus = () => root.all("div").filter((d) => d.getAttribute("role") === "menu");
  const onPage = (tag = "button") => {
    const el = doc.createElement(tag);
    page.insertBefore(el, null);
    return el;
  };
  return { doc, root, page, opener, draw, ask, shim, esc, menu, item, menus, onPage, changed, watching: () => watchers.size, log, dialogs, button, focused, reports: () => reported.map(String) };
}

const ASK: Ask = { title: "t", text: "x", ok: "OK", destructive: true, yes: () => {}, no: null, back: null };

Deno.test("overlays: a confirm is drawn as #confirm, an alertdialog with its title, text and buttons, Cancel focused", () => {
  const l = layer();
  l.ask("Clear");
  assertEquals(l.dialogs().map((d) => [d.getAttribute("id"), d.getAttribute("class"), d.getAttribute("aria-modal")]), [
    ["confirm", "confirm", "true"],
  ]);
  assertEquals(l.root.all("h3").map((e) => e.text), ["Clear"]);
  assertEquals(l.root.all("p").map((e) => e.text), ["Clear?"]);
  assertEquals(l.root.all("button").map((b) => [b.text, b.getAttribute("class")]), [
    ["Cancel", "btn ghost"],
    ["OK Clear", "btn danger"],
  ]);
  assertEquals(l.focused(), "Cancel");
  const d = l.dialogs()[0]!;
  assertEquals(l.root.all("h3")[0]!.getAttribute("id"), d.getAttribute("aria-labelledby"));
  assertEquals(l.root.all("p")[0]!.getAttribute("id"), d.getAttribute("aria-describedby"));
  assertEquals(l.reports(), []);
});

Deno.test("overlays: not destructive, OK has no warning colour", () => {
  const l = layer();
  l.shim.ask({ ...ASK, destructive: false });
  l.draw();
  assertEquals(l.button("OK").getAttribute("class"), "btn");
});

Deno.test("overlays: OK calls yes once and never no, closes and gives the focus back to the opener", () => {
  const l = layer();
  l.ask("Clear");
  l.button("OK Clear").click();
  assertEquals(l.log, ["yes Clear"]);
  assertEquals(l.doc.activeElement === l.opener, true);
  l.draw();
  assertEquals(l.dialogs().length, 0);
  l.esc(); // closed: nothing left to answer, so the page hears it
  assertEquals(l.log, ["yes Clear", "page heard Escape", "document heard Escape"]);
});

Deno.test("overlays: Cancel calls no once, closes and gives the focus back to the opener", () => {
  const l = layer();
  l.ask("Clear");
  l.button("Cancel").click();
  l.draw();
  assertEquals(l.log, ["no Clear"]);
  assertEquals(l.dialogs().length, 0);
  assertEquals(l.doc.activeElement === l.opener, true);
});

Deno.test("overlays: Esc calls no once, nothing behind sees it, and the focus goes back; with none open the page has it", () => {
  const l = layer();
  l.ask("Clear");
  const e = l.esc();
  l.draw();
  assertEquals(l.log, ["no Clear"]); // once: utsikt, at the document, never heard it either
  assertEquals(e.defaultPrevented, false);
  assertEquals(l.dialogs().length, 0);
  assertEquals(l.doc.activeElement === l.opener, true);
  l.esc();
  assertEquals(l.log, ["no Clear", "page heard Escape", "document heard Escape"]);
});

Deno.test("overlays: with a menu open over a confirm, Esc closes the menu only", () => {
  const l = layer();
  l.ask("Clear");
  l.menu("Track", [l.item("Play")], l.button("OK Clear") as El);
  assertEquals(l.menus().length, 1);
  l.esc();
  l.draw();
  assertEquals(l.log, ["closed Track"]);
  assertEquals([l.menus().length, l.dialogs().length], [0, 1]);
  l.esc();
  assertEquals(l.log, ["closed Track", "no Clear"]);
});

Deno.test("overlays: another key goes on to the page", () => {
  const l = layer();
  l.opener.focus();
  l.doc.press("k");
  assertEquals(l.log, ["page heard k", "document heard k"]);
});

Deno.test("overlays: an opener gone from the page gets no focus", () => {
  const l = layer();
  l.ask("Clear");
  l.opener.parent!.removeChild(l.opener);
  l.button("Cancel").click();
  l.draw();
  assertEquals(l.log, ["no Clear"]);
  assertEquals(l.doc.activeElement === l.opener, false);
});

Deno.test("overlays: Tab and Shift+Tab wrap inside the confirm", () => {
  const l = layer();
  l.ask("Clear");
  l.doc.press("Tab");
  assertEquals(l.focused(), "OK Clear");
  l.doc.press("Tab");
  assertEquals(l.focused(), "Cancel");
  l.doc.press("Tab", { shiftKey: true });
  assertEquals(l.focused(), "OK Clear");
});

Deno.test("overlays: a confirm over a confirm stacks; each is answered on its own, the top first", () => {
  const l = layer();
  l.ask("First");
  l.ask("Second", null); // asked while the first has the focus, e.g. by a plugin
  assertEquals(l.dialogs().length, 2);
  assertEquals(l.log, []);
  assertEquals(l.dialogs().map((d) => d.getAttribute("id")), [null, "confirm"]); // one #confirm: the top one
  assertEquals(l.focused(), "Cancel");
  assertEquals(l.dialogs()[1]!.contains(l.doc.activeElement), true);
  // The one under it gives nothing while the top one is open.
  l.dialogs()[0]!.all("button")[1]!.click();
  assertEquals(l.log, []);
  l.esc();
  l.draw();
  assertEquals(l.log, ["no Second"]); // only the top one, and nothing behind
  assertEquals(l.dialogs().map((d) => d.getAttribute("id")), ["confirm"]);
  assertEquals(l.dialogs()[0]!.contains(l.doc.activeElement), true);
  assertEquals(l.focused(), "Cancel");
  l.button("OK First").click();
  l.draw();
  assertEquals(l.log, ["no Second", "yes First"]);
  assertEquals(l.dialogs().length, 0);
  assertEquals(l.doc.activeElement === l.opener, true); // where the first came from
});

Deno.test("overlays: the top one's OK answers only it, and the focus goes to the one under it", () => {
  const l = layer();
  l.ask("First");
  l.ask("Second", null);
  l.button("OK Second").click();
  l.draw();
  assertEquals(l.log, ["yes Second"]);
  assertEquals(l.focused(), "Cancel");
  assertEquals(l.dialogs()[0]!.contains(l.doc.activeElement), true);
});

Deno.test("overlays: two asked before a draw stack too, the second on top with the focus", () => {
  const l = layer();
  l.opener.focus();
  l.shim.ask({ ...ASK, title: "First", ok: "OK First" });
  l.shim.ask({ ...ASK, title: "Second", ok: "OK Second" });
  l.draw();
  assertEquals(l.root.all("h3").map((e) => e.text), ["First", "Second"]);
  assertEquals(l.dialogs()[1]!.contains(l.doc.activeElement), true);
});

Deno.test("menu: drawn as #menu with its head, items and separators, the first enabled item focused", () => {
  const l = layer();
  l.menu("Track", [l.item("Play", { disabled: true }), "-", l.item("Queue", { cls: "primary", busy: true })]);
  const m = l.menus();
  assertEquals(m.map((d) => [d.getAttribute("id"), d.getAttribute("class"), d.getAttribute("tabindex")]), [["menu", "menu", "-1"]]);
  assertEquals(l.root.all("div").filter((d) => d.getAttribute("class") === "mh").map((d) => d.text), ["Trackby someone"]);
  assertEquals(l.root.all("button").map((b) => [b.text, b.getAttribute("role"), b.getAttribute("class"), b.getAttribute("disabled"), b.getAttribute("aria-busy")]), [
    ["Play", "menuitem", null, "disabled", null],
    ["Queue", "menuitem", "primary", null, "true"],
  ]);
  assertEquals(l.root.all("div").filter((d) => d.getAttribute("class") === "sep").length, 1);
  assertEquals(l.root.all("use").map((u) => u.getAttribute("href")), ["#i-play", "#i-play"]);
  assertEquals(l.focused(), "Queue");
  assertEquals(l.reports(), []);
});

Deno.test("menu: with no enabled item the menu itself has the focus", () => {
  const l = layer();
  l.menu("Bandcamp", [l.item("Loading…", { disabled: true })]);
  assertEquals(l.doc.activeElement === l.menus()[0], true);
});

Deno.test("menu: the opener has the anchor class while its menu is open, and loses it when it closes", () => {
  const l = layer();
  l.opener.setAttribute("class", "icon-btn");
  l.menu("Track", [l.item("Play")]);
  assertEquals(l.opener.getAttribute("class"), "icon-btn opening");
  l.esc();
  l.draw();
  assertEquals(l.opener.getAttribute("class"), "icon-btn");
  assertEquals(l.log, ["closed Track"]);
});

Deno.test("menu: Esc closes it, gives the focus back to the opener, and nothing behind hears it", () => {
  const l = layer();
  l.menu("Track", [l.item("Play")]);
  l.esc();
  l.draw();
  assertEquals(l.log, ["closed Track"]);
  assertEquals(l.menus().length, 0);
  assertEquals(l.doc.activeElement === l.opener, true);
  l.esc();
  assertEquals(l.log, ["closed Track", "page heard Escape", "document heard Escape"]);
});

Deno.test("menu: a click outside closes it once, even when the page stops the click", () => {
  const l = layer();
  const other = l.onPage("span");
  other.addEventListener("click", (e) => e.stopPropagation());
  l.menu("Track", [l.item("Play")]);
  other.click();
  l.draw();
  assertEquals(l.log, ["closed Track"]);
  assertEquals(l.menus().length, 0);
  assertEquals(l.opener.getAttribute("class"), "");
  other.click();
  l.draw();
  assertEquals(l.log, ["closed Track"]);
});

Deno.test("menu: on a phone, a click on the scrim closes it", () => {
  const l = layer();
  l.menu("Track", [l.item("Play")]);
  const scrim = l.root.all("div").find((d) => d.getAttribute("id") === "menu-scrim")!;
  assertEquals(scrim.getAttribute("class"), "menu-scrim");
  scrim.click();
  l.draw();
  assertEquals(l.log, ["closed Track"]);
  assertEquals(l.root.all("div").length, 0);
});

Deno.test("menu: more on another row while a menu is open closes it and opens that row's, anchored there", () => {
  const l = layer();
  const more = l.onPage();
  more.addEventListener("click", () => l.menu("Second", [l.item("Queue")], more));
  l.menu("First", [l.item("Play")]);
  more.click();
  l.draw();
  assertEquals(l.log, ["closed First"]);
  assertEquals(l.menus().length, 1);
  assertEquals(l.root.all("button").map((b) => b.text), ["Queue"]);
  assertEquals(l.focused(), "Queue");
  assertEquals([l.opener.getAttribute("class"), more.getAttribute("class")], ["", "opening"]);
  l.esc();
  assertEquals(l.log, ["closed First", "closed Second"]);
});

Deno.test("menu: a menu opened over a menu replaces it; the first one's onClose runs once", () => {
  const l = layer();
  l.menu("Loading", [l.item("Loading…", { disabled: true })]);
  l.menu("Loaded", [l.item("Mix")]);
  assertEquals(l.log, ["closed Loading"]);
  assertEquals(l.root.all("button").map((b) => b.text), ["Mix"]);
  assertEquals(l.focused(), "Mix");
  assertEquals(l.opener.getAttribute("class"), "opening");
  l.shim.closeMenu();
  l.draw();
  assertEquals(l.log, ["closed Loading", "closed Loaded"]);
  assertEquals(l.opener.getAttribute("class"), "");
  l.shim.closeMenu(); // none open: nothing
  assertEquals(l.log, ["closed Loading", "closed Loaded"]);
});

Deno.test("menu: choosing an item puts the focus on the home row, then runs onClose once, then the item", () => {
  const l = layer();
  const row = l.onPage("div");
  row.setAttribute("tabindex", "0");
  l.menu("Track", [l.item("Play", {}, row)], l.opener, row);
  l.button("Play").click();
  l.draw();
  assertEquals(l.log, ["closed Track", "ran Play from home"]);
  assertEquals(l.doc.activeElement === row, true);
  assertEquals(l.menus().length, 0);
  l.esc();
  assertEquals(l.log, ["closed Track", "ran Play from home", "document heard Escape"]);
});

Deno.test("menu: an item that opens a menu (Set energy) leaves that one open, anchored on the same opener", () => {
  const l = layer();
  l.menu("Track", [l.item("Set energy", { fn: () => l.menu("Energy", [l.item("Energy 5")]) })]);
  l.button("Set energy").click();
  l.draw();
  assertEquals(l.log, ["closed Track"]);
  assertEquals(l.root.all("button").map((b) => b.text), ["Energy 5"]);
  assertEquals(l.focused(), "Energy 5");
  assertEquals(l.opener.getAttribute("class"), "opening");
});

Deno.test("menu: a redraw that replaces the opener moves the anchor class to its replacement, and the menu stays open", () => {
  const l = layer();
  let twin: El | null = null;
  l.menu("Track", [l.item("Play")], l.opener, null, () => (l.opener.isConnected ? l.opener : twin));
  assertEquals(l.watching(), 1);
  l.changed(); // a change elsewhere on the page: nothing moves
  assertEquals(l.opener.getAttribute("class"), "opening");
  const fresh = l.onPage() as El;
  twin = fresh;
  l.page.removeChild(l.opener); // the Up next panel drawn anew
  l.changed();
  l.draw();
  assertEquals([fresh.getAttribute("class"), l.opener.getAttribute("class")], ["opening", ""]); // on exactly one
  assertEquals(l.menus().length, 1);
  assertEquals(l.focused(), "Play");
  assertEquals(l.log, []);
  l.esc();
  l.draw();
  assertEquals(fresh.getAttribute("class"), "");
  assertEquals(l.doc.activeElement === fresh, true); // the focus goes back to the replacement
  assertEquals([l.log, l.watching()], [["closed Track"], 0]);
});

Deno.test("menu: a redraw that takes the opener away with nothing in its place closes the menu once", () => {
  const l = layer();
  l.menu("Track", [l.item("Play")]);
  l.page.removeChild(l.opener);
  l.changed();
  l.draw();
  assertEquals(l.menus().length, 0);
  assertEquals(l.log, ["closed Track"]);
  assertEquals(l.watching(), 0);
  l.changed();
  assertEquals(l.log, ["closed Track"]);
});

Deno.test("menu: a confirm asked while a menu is open takes its place", () => {
  const l = layer();
  l.menu("Track", [l.item("Play")]);
  l.ask("Bin it", null);
  assertEquals([l.menus().length, l.dialogs().length], [0, 1]);
  assertEquals(l.log, ["closed Track"]);
  assertEquals(l.opener.getAttribute("class"), "");
  l.esc();
  l.draw();
  assertEquals(l.log, ["closed Track", "no Bin it"]);
  assertEquals(l.doc.activeElement === l.opener, true); // where the menu's focus would have gone
});

Deno.test("menu: a disabled item does nothing, and the menu stays open", () => {
  const l = layer();
  l.menu("Add to playlist", [l.item("Mix (this playlist)", { disabled: true }), l.item("Party")]);
  l.button("Mix (this playlist)").click();
  l.draw();
  assertEquals(l.log, []);
  assertEquals(l.menus().length, 1);
});

// update and escape are pure: callbacks come back as effects, and a close carries the overlay's id.

const asked = (s: State, ask: Ask) => update(s, { type: "asked", ask });

Deno.test("update: asking gives each confirm the next id, on top, and calls nothing", () => {
  let yes = 0;
  const one = asked(INIT, { ...ASK, yes: () => yes++ });
  const two = asked(one.state, { ...ASK, title: "u" });
  assertEquals(two.state.confirms.map((c) => [c.id, c.title]), [[0, "t"], [1, "u"]]);
  assertEquals(two.state.next, 2);
  assertEquals([one.effects.length, two.effects.length, yes], [0, 0, 0]);
});

Deno.test("update: an answer returns the callback as an effect, focus first when the last one closes", () => {
  const yes = () => "y";
  const no = () => "n";
  const back = { opener: null, home: null };
  const open = asked(INIT, { ...ASK, yes, no, back }).state;
  const ok = update(open, { type: "answered", id: 0, yes: true });
  assertEquals(ok.state.confirms.length, 0);
  assertEquals(ok.effects.map((e) => e.type), ["focus", "call"]);
  assertEquals(ok.effects[1]!.type === "call" && ok.effects[1].fn === yes, true);
  const cancel = update(open, { type: "answered", id: 0, yes: false });
  assertEquals(cancel.effects[1]!.type === "call" && cancel.effects[1].fn === no, true);
});

Deno.test("update: closing one over another leaves the focus to the stack; no `no` calls nothing", () => {
  const two = asked(asked(INIT, ASK).state, { ...ASK, back: { opener: null, home: null } }).state;
  const top = update(two, { type: "answered", id: 1, yes: false });
  assertEquals(top.state.confirms.map((c) => c.id), [0]);
  assertEquals(top.effects, []);
});

Deno.test("update: a stale close, for an id already closed or never opened, does nothing", () => {
  const open = asked(INIT, ASK).state;
  const closed = update(open, { type: "answered", id: 0, yes: true }).state;
  for (const s of [open, closed]) {
    const again = update(s, { type: "answered", id: 7, yes: true });
    assertEquals(again.state === s, true);
    assertEquals(again.effects, []);
  }
  assertEquals(update(closed, { type: "answered", id: 0, yes: false }).effects, []);
});

Deno.test("escape: answers the top confirm no; with none open, nothing", () => {
  assertEquals(escape(INIT), null);
  const two = asked(asked(INIT, ASK).state, ASK).state;
  assertEquals(escape(two), { type: "answered", id: 1, yes: false });
  const one = update(two, escape(two)!).state;
  assertEquals(escape(one), { type: "answered", id: 0, yes: false });
});

const MENU: MenuAsk = { head: null, entries: [], onClose: null, back: null, anchor: null, follow: null };
const opened = (s: State, menu: MenuAsk) => update(s, { type: "menuOpened", menu });

Deno.test("update: a stale menu close, from a menu the next one replaced in the same click, does nothing", () => {
  const first = opened(INIT, MENU).state;
  const second = opened(first, { ...MENU, head: ["second"] }).state;
  assertEquals(second.menu?.id, 1);
  const stale = update(second, { type: "menuClosed", id: 0 });
  assertEquals(stale.state === second, true);
  assertEquals(stale.effects, []);
  assertEquals(update(second, { type: "chosen", id: 0, at: 0 }).state === second, true);
});

Deno.test("update: choosing returns the anchor, focus, onClose and the item as effects, in that order", () => {
  const fn = () => "f";
  const onClose = () => "c";
  const anchor = { isConnected: true, focus: () => {}, classList: { toggle: () => true } };
  const back = { opener: null, home: null };
  const item = { icon: null, label: "x", fn, cls: null, disabled: false, busy: false };
  // Each effect as text, with what it acts on: compared as JSON, functions would all look alike.
  const said = (effects: readonly Effect[]) =>
    effects.map((e) =>
      e.type === "anchor"
        ? (e.anchor === anchor ? "anchor " : "?") + (e.on ? "on" : "off")
        : e.type === "focus"
        ? (e.back === back ? "focus back" : "?")
        : e.type === "call" && e.fn === onClose
        ? "onClose"
        : e.type === "call" && e.fn === fn
        ? "item"
        : "?"
    );
  const open = opened(INIT, { ...MENU, entries: ["-", item], onClose, back, anchor });
  assertEquals(said(open.effects), ["anchor on"]);
  const chosen = update(open.state, { type: "chosen", id: 0, at: 1 });
  assertEquals(chosen.state.menu, null);
  assertEquals(said(chosen.effects), ["anchor off", "focus back", "onClose", "item"]);
  const replaced = opened(open.state, MENU);
  assertEquals(said(replaced.effects), ["anchor off", "onClose"]); // the next menu takes the focus
  for (const at of [0, 2]) assertEquals(update(open.state, { type: "chosen", id: 0, at }).effects, []); // a separator, or none
  const off = opened(INIT, { ...MENU, entries: [{ ...item, disabled: true }] }).state;
  assertEquals(update(off, { type: "chosen", id: 0, at: 0 }).state === off, true);
});

Deno.test("update: a confirm asked while a menu is open takes its place; its focus goes back where the menu's would", () => {
  const onClose = () => "c";
  const anchor = { isConnected: true, focus: () => {}, classList: { toggle: () => true } };
  const back = { opener: anchor, home: null };
  const menu = opened(INIT, { ...MENU, onClose, back, anchor }).state;
  const both = asked(menu, { ...ASK, back: { opener: null, home: null } });
  assertEquals([both.state.menu, both.state.confirms.map((c) => c.id), both.state.next], [null, [1], 2]);
  assertEquals(both.state.confirms[0]!.back === back, true);
  assertEquals(both.effects.map((e) => e.type === "call" ? (e.fn === onClose ? "onClose" : "?") : e.type), ["anchor", "onClose"]);
  assertEquals(escape(both.state), { type: "answered", id: 1, yes: false });
});

Deno.test("update: a moved anchor moves the menu; none in its place closes it; a stale move does nothing", () => {
  const onClose = () => "c";
  const old = { isConnected: false, focus: () => {}, classList: { toggle: () => true } };
  const twin = { ...old, isConnected: true };
  const open = opened(INIT, { ...MENU, onClose, back: { opener: old, home: null }, anchor: old }).state;
  const moved = update(open, { type: "moved", id: 0, anchor: twin });
  assertEquals([moved.state.menu?.anchor === twin, moved.state.menu?.back?.opener === twin], [true, true]);
  // The class leaves the old one first, so exactly one element has it.
  assertEquals(moved.effects.map((e) => e.type === "anchor" && [e.anchor === old ? "old" : e.anchor === twin ? "twin" : "?", e.on]), [["old", false], ["twin", true]]);
  const gone = update(open, { type: "moved", id: 0, anchor: null });
  assertEquals(gone.state.menu, null);
  assertEquals(gone.effects.map((e) => e.type === "call" ? (e.fn === onClose ? "onClose" : "?") : e.type), ["anchor", "focus", "onClose"]);
  assertEquals(update(open, { type: "moved", id: 7, anchor: null }).state === open, true);
});

Deno.test("update: an anchor that draws its own mark is never written: no anchor effect on open, choice, move or close", () => {
  const item: Entry = { icon: null, label: "x", fn: () => {}, cls: null, disabled: false, busy: false };
  const anchor = { isConnected: true, focus: () => {}, classList: { toggle: () => true } };
  const twin = { ...anchor };
  const menu: MenuAsk = { ...MENU, entries: [item], back: { opener: anchor, home: null }, anchor, drawsMark: true };
  const types = (effects: readonly Effect[]) => effects.map((e) => e.type);
  const open = opened(INIT, menu);
  const moved = update(open.state, { type: "moved", id: 0, anchor: twin });
  const chosen = update(moved.state, { type: "chosen", id: 0, at: 0 });
  const closed = update(opened(INIT, menu).state, { type: "menuClosed", id: 0 });
  assertEquals([types(open.effects), types(moved.effects), types(chosen.effects), types(closed.effects)], [[], [], ["focus", "call"], ["focus"]]);
  assertEquals(moved.state.menu?.anchor === twin, true); // it still follows its anchor
});

Deno.test("escape: closes the menu first, then the top confirm", () => {
  const both = opened(asked(INIT, ASK).state, MENU).state;
  assertEquals(escape(both), { type: "menuClosed", id: 1 });
  assertEquals(escape(update(both, escape(both)!).state), { type: "answered", id: 0, yes: false });
});

/* ------------------------------------------------------------ a sheet (#262 S5.3b) */

/** A counter sheet: "add" counts, "done" closes with the count as its effect; it opens asking "hello". */
const BACK = { opener: null, home: null };
const COUNTER: SheetAsk<number, string, string> = {
  init: { state: 0, effects: ["hello"] },
  update: (n, msg) => (msg === "add" ? { state: n + 1, effects: [] } : msg === "done" ? { state: null, effects: ["count " + n] } : { state: n, effects: [] }),
  view: (n, lift) => [viewsOf<Action>()("p", { on: { click: lift("add") } } as never, String(n))],
  run: () => {},
  back: BACK,
};
const kinds = (effects: readonly Effect[]) => effects.map((e) => (e.type === "sheet" ? "sheet " + e.effect : e.type));

Deno.test("update: a sheet opens with the next id and runs its first effects; a message updates it; a null state closes it, the focus back before its effects", () => {
  const open = update(INIT, { type: "sheetOpened", sheet: COUNTER });
  assertEquals([open.state.sheet!.id, open.state.sheet!.state, kinds(open.effects)], [0, 0, ["sheet hello"]]);
  const added = update(open.state, { type: "sheetTold", id: 0, msg: "add" });
  assertEquals([added.state.sheet!.state, added.effects], [1, []]);
  const done = update(added.state, { type: "sheetTold", id: 0, msg: "done" });
  assertEquals([done.state.sheet, kinds(done.effects)], [null, ["focus", "sheet count 1"]]);
  // A stale message, for a sheet closed or never opened, does nothing.
  assertEquals(update(done.state, { type: "sheetTold", id: 0, msg: "add" }).state === done.state, true);
});

Deno.test("update: a sheet opened while a menu is open takes its place; Esc closes the sheet with no effect of its own", () => {
  const menu = opened(INIT, MENU).state;
  const open = update(menu, { type: "sheetOpened", sheet: COUNTER });
  assertEquals([open.state.menu, open.state.sheet!.id], [null, 1]);
  const closed = update(open.state, escape(open.state)!);
  assertEquals([closed.state.sheet, kinds(closed.effects)], [null, ["focus"]]);
});

Deno.test("escape: closes the menu first, then the top confirm, then the sheet", () => {
  const sheeted = update(INIT, { type: "sheetOpened", sheet: COUNTER }).state;
  const all = opened(update(sheeted, { type: "asked", ask: ASK }).state, MENU).state;
  const order: string[] = [];
  let s = all;
  for (let a = escape(s); a; a = escape(s)) {
    order.push(a.type);
    s = update(s, a).state;
  }
  assertEquals(order, ["menuClosed", "answered", "sheetClosed"]);
});

Deno.test("sheet: drawn under a confirm as a modal, its messages lifted to the layer; told after it closed, nothing", () => {
  const { root, shim, draw, ask } = layer();
  const sheet = shim.sheet(COUNTER);
  draw();
  ask("over");
  const p = () => root.all("p").find((e) => e.parent instanceof FakeElement && e.parent.getAttribute("data-layer-sheet") !== null);
  assertEquals([root.children[0] instanceof FakeElement && root.children[0].getAttribute("data-layer-sheet"), p()!.text, sheet.isOpen()], ["", "0", true]);
  sheet.tell("add");
  draw();
  assertEquals(p()!.text, "1");
  sheet.tell("done");
  draw();
  sheet.tell("add");
  draw();
  assertEquals([p(), sheet.isOpen()], [undefined, false]);
});
