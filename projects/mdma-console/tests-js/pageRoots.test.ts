/// <reference lib="deno.ns" />
// Deno.test's types; deno.json leaves deno.ns out so browser code can't use Deno
// A root's one lifecycle (pageRoots.ts, #262 S5.0, ADR-073): what `mountRoot` runs, and what its `stop`
// leaves behind (nothing drawn, nothing dispatched, nothing observed or heard); and `mountPage`, a page
// as an ordered stack of empty hosts, every part stopped when the route leaves. On an in-memory page,
// its frames run when the test says.
import { Browser, type El } from "./fakeBrowser.ts";
import { assertEquals, markup } from "./fakeNode.ts";
import { handFrames } from "./handFrames.ts";
import { emptyHost, mountPage, mountRoot, type Part } from "../static/js/pageRoots.ts";
import type { Step } from "../static/js/ui/app.ts";
import { type View, viewsOf } from "../static/js/ui/view.ts";
import type { HostElement } from "../static/js/ui/reconcile.ts";

type Action = { type: "add" } | { type: "seen"; top: number } | { type: "sized"; height: number };
type Effect = { type: "later" };
interface State {
  readonly n: number;
  readonly seen: number[];
  readonly sizes: number[];
}

const v = viewsOf<Action>();
const update = (s: State, a: Action): Step<State, Effect> => {
  switch (a.type) {
    case "add":
      return { state: { ...s, n: s.n + 1 }, effects: [{ type: "later" }] };
    case "seen":
      return { state: { ...s, seen: [...s.seen, a.top] }, effects: [] };
    case "sized":
      return { state: { ...s, sizes: [...s.sizes, a.height] }, effects: [] };
  }
};
// A list that watches where the window is and its own size, as a windowed list's `ul` does.
const listView = (s: State): View<Action>[] => [
  v("ul", {
    watch: {
      viewport: ({ top }) => ({ type: "seen", top }),
      resized: ({ height }) => ({ type: "sized", height }),
    },
  }, Array.from({ length: s.n }, (_, i) => v("li", { key: String(i) }, String(i)))),
  v("button", { type: "button", on: { click: { type: "add" } } }, "Add"),
];
const INIT: Step<State, Effect> = { state: { n: 1, seen: [], sizes: [] }, effects: [{ type: "later" }] };

/** A root on a fake page; its draws run when the test says, its `later` effects are kept to answer by hand. */
function root() {
  const doc = new Browser();
  const host = doc.el("div");
  doc.body.append(host);
  const draws: (() => void)[] = [];
  const reported: unknown[] = [];
  const later: ((a: Action) => void)[] = [];
  const updates: Action[] = [];
  const counted = (s: State, a: Action) => (updates.push(a), update(s, a));
  const r = mountRoot(host as unknown as HostElement, { init: INIT, update: counted, view: listView }, {
    doc,
    frames: handFrames(doc, (d) => draws.push(d)),
    report: (e) => reported.push(e),
  }, (effect, act) => {
    if (effect.type === "later") later.push(act);
  });
  /** The draws asked for, then the frames (measures) they asked for, and the observers' news. */
  const frame = () => {
    for (let i = 0; i < 10 && (draws.length || doc.frames.length); i++) {
      draws.splice(0).forEach((d) => d());
      doc.tick();
      doc.deliver();
    }
  };
  return { doc, host, r, frame, later, updates, reported };
}

Deno.test("mountRoot draws the app's view in the host through the page's frames, and a click dispatches", () => {
  const p = root();
  assertEquals(p.host.children.length, 0);
  p.frame();
  assertEquals(markup(p.host), "div(ul(li) button)");
  (p.host.querySelector("button") as El).click();
  p.frame();
  assertEquals([p.host.querySelectorAll("li").length, p.reported], [2, []]);
});

Deno.test("after stop, the host is drawn empty at once, and observers and the window's listeners are released", () => {
  const p = root();
  p.doc.viewport.innerHeight = 600;
  p.frame();
  const before = [p.doc.resizer!.nodes.length, p.doc.viewport.listeners.map((l) => l.type)];
  p.r.stop();
  assertEquals(
    [before, markup(p.host), p.doc.resizer!.nodes.length, p.doc.viewport.listeners.length, p.doc.listeners.length],
    [[1, ["scroll", "resize"]], "div", 0, 0, 0],
  );
});

Deno.test("after stop, no action reaches update: not its dispatch, not an effect's late answer, not a draw queued before", () => {
  const p = root();
  p.frame();
  p.r.dispatch({ type: "add" }); // a draw queued, not yet run
  const late = p.later.splice(0);
  const counted = p.updates.length;
  p.r.stop();
  p.r.dispatch({ type: "add" });
  late.forEach((act) => act({ type: "add" }));
  p.doc.viewport.scroll(100);
  p.frame();
  assertEquals([p.updates.length - counted, markup(p.host), p.reported], [0, "div", []]);
});

Deno.test("stop twice is stop once", () => {
  const p = root();
  p.frame();
  p.r.stop();
  p.r.stop();
  assertEquals([markup(p.host), p.reported], ["div", []]);
});

Deno.test("a stop whose empty draw throws still stops the root and releases what its effects handed over, then throws", () => {
  const doc = new Browser();
  const host = doc.el("div");
  doc.body.append(host);
  const draws: (() => void)[] = [];
  const updates: Action[] = [];
  const released: string[] = [];
  const told: { gone: () => boolean; onStop: (release: () => void) => void }[] = [];
  const r = mountRoot(host as unknown as HostElement, { init: INIT, update: (s: State, a: Action) => (updates.push(a), update(s, a)), view: listView }, {
    doc,
    frames: handFrames(doc, (d) => draws.push(d)),
    report: (e) => {
      throw e;
    },
  }, (_effect, _act, at) => {
    told.push(at);
    at.onStop(() => released.push("poll " + told.length));
  });
  draws.splice(0).forEach((d) => d());
  r.onStop(() => released.push("registry"));
  host.removeChild = () => {
    throw new Error("the page refused");
  };
  let thrown = "";
  try {
    r.stop();
  } catch (e) {
    thrown = String(e);
  }
  r.dispatch({ type: "add" });
  told[0]!.onStop(() => released.push("late"));
  assertEquals([thrown, released, updates, told[0]!.gone()], ["Error: the page refused", ["poll 1", "registry", "late"], [], true]);
});

Deno.test("after stop, run is told no state drawn, also when the empty draw throws", () => {
  const drawnAfter = (refuse: boolean) => {
    const doc = new Browser();
    const host = doc.el("div");
    doc.body.append(host);
    const draws: (() => void)[] = [];
    let at: { drawn: () => State | null } | null = null;
    const r = mountRoot(host as unknown as HostElement, { init: INIT, update, view: listView }, {
      doc,
      frames: handFrames(doc, (d) => draws.push(d)),
      report: () => {},
    }, (_effect, _act, told) => void (at = told));
    draws.splice(0).forEach((d) => d());
    const before = at!.drawn()?.n ?? null;
    if (refuse) {
      host.removeChild = () => {
        throw new Error("the page refused");
      };
    }
    r.stop();
    return [before, at!.drawn()];
  };
  assertEquals([drawnAfter(false), drawnAfter(true)], [[1, null], [1, null]]);
});

Deno.test("run is told the state last drawn, and none before the first draw", () => {
  const doc = new Browser();
  const host = doc.el("div");
  doc.body.append(host);
  const draws: (() => void)[] = [];
  const told: (number | null)[] = [];
  const r = mountRoot(host as unknown as HostElement, { init: INIT, update, view: listView }, {
    doc,
    frames: handFrames(doc, (d) => draws.push(d)),
    report: (e) => {
      throw e;
    },
  }, (_effect, _act, at) => told.push(at.drawn()?.n ?? null));
  draws.splice(0).forEach((d) => d());
  r.dispatch({ type: "add" }); // the effect runs before this state is drawn
  assertEquals(told, [null, 1]);
});

/** A part that logs its life: mounted on which host, and stopped. */
const logged = (name: string, log: string[]): Part => (host) => {
  log.push(name + " in " + (host as unknown as El).getAttribute("data-n"));
  return () => log.push(name + " stopped");
};

Deno.test("mountPage gives each part an empty host of its own, in order, and stops them all", () => {
  const doc = new Browser();
  const view = doc.el("section");
  doc.body.append(view);
  const log: string[] = [];
  let n = 0;
  const numbered = (part: Part): Part => (host) => {
    (host as unknown as El).setAttribute("data-n", String(n++));
    return part(host);
  };
  const stop = mountPage(view as unknown as HostElement, [numbered(logged("head", log)), numbered(() => {}), numbered(logged("list", log))], doc);
  const shape = markup(view);
  stop();
  assertEquals([shape, log], ["section(div div div)", ["head in 0", "list in 2", "head stopped", "list stopped"]]);
});

Deno.test("mountPage stops every part on leave, even when one's stop throws, and says what threw", () => {
  const doc = new Browser();
  const view = doc.el("section");
  const log: string[] = [];
  const stop = mountPage(view as unknown as HostElement, [() => () => {
    throw new Error("broken");
  }, () => () => log.push("second stopped")], doc);
  let thrown = "";
  try {
    stop();
  } catch (e) {
    thrown = String(e);
  }
  assertEquals([log, thrown], [["second stopped"], "Error: broken"]);
});

Deno.test("mountPage with real roots: leaving draws each root empty and stops its actions", () => {
  const doc = new Browser();
  const view = doc.el("section");
  doc.body.append(view);
  const draws: (() => void)[] = [];
  const world = { doc, frames: handFrames(doc, (d: () => void) => draws.push(d)), report: (e: unknown) => {
    throw e;
  } };
  const dispatches: ((a: Action) => void)[] = [];
  const part: Part = (host) => {
    const r = mountRoot(host, { init: INIT, update, view: listView }, world, () => {});
    dispatches.push(r.dispatch);
    return r.stop;
  };
  const stop = mountPage(view as unknown as HostElement, [part, part], doc);
  draws.splice(0).forEach((d) => d());
  const drawn = markup(view);
  stop();
  dispatches.forEach((d) => d({ type: "add" }));
  draws.splice(0).forEach((d) => d());
  assertEquals([drawn, markup(view)], ["section(div(ul(li) button) div(ul(li) button))", "section(div div)"]);
});

Deno.test("emptyHost: an empty element apart from the page, with its attributes: the host of a root or of a part made elsewhere", () => {
  const doc = new Browser();
  const box = emptyHost(doc, { attrs: { class: "editor", role: "dialog" } }) as unknown as El;
  const span = emptyHost(doc, { tag: "span" }) as unknown as El;
  assertEquals(
    [markup(box), box.namespaceURI, box.parent === null, box.children.length, markup(span)],
    ["div.editor[dialog]", "http://www.w3.org/1999/xhtml", true, 0, "span"],
  );
});
