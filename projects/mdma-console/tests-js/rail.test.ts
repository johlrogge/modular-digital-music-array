/// <reference lib="deno.ns" />
// Deno.test's types; deno.json leaves deno.ns out so browser code can't use Deno
// The rail's Playlists list as a root (rail.ts, #262 S5.2), on an in-memory page whose draws run when the
// test says, its world faked: the library, the address, the events it hears. The tiles are compared with
// the frozen DOM tile of the rail (fixtures/dom_cards.json) in home.test.ts.
import { Browser, type El } from "./fakeBrowser.ts";
import { assertEquals } from "./fakeNode.ts";
import { handFrames } from "./handFrames.ts";
import { playlistAt, railPlaylists, type World } from "../static/js/rail.ts";
import type { HostElement } from "../static/js/ui/reconcile.ts";
import type { Library } from "../static/js/listViews.ts";
import type { ApiPlaylist, ApiTrack } from "../types/api.d.ts";

const track = (
  hash: string,
  album: string,
  cover: string | null,
): ApiTrack => ({
  hash,
  title: hash,
  artist: "Ann",
  album,
  cover_url: cover,
  marks: [],
} as unknown as ApiTrack);
const TRACKS = [
  track("a", "Blue", "/covers/b"),
  track("b", "Red", "/covers/r"),
  track("c", "Green", null),
];
const pl = (
  name: string,
  hashes: string[],
): ApiPlaylist => ({ name, hashes, unavailable: 0 } as ApiPlaylist);

/** The rail's list on a fake page: its library, address and events as the test sets them; draws run by `draw()`. */
function rail(playlists: ApiPlaylist[], at = "#/home") {
  const doc = new Browser();
  const host = doc.el("div", { id: "rail-playlists" });
  doc.body.append(host);
  const draws: (() => void)[] = [];
  let library: Library = {
    tracks: TRACKS,
    byHash: new Map(TRACKS.map((t) => [t.hash, t])),
    playlists,
  };
  let hash = at;
  const heard = new Map<string, () => void>();
  const world: World = {
    doc,
    frames: handFrames(doc, (d) => draws.push(d)),
    report: (e) => {
      throw e;
    },
    library: () => library,
    hash: () => hash,
    listen: (event, fn) => (heard.set(event, fn), () => heard.delete(event)),
    moved: (
      fn,
    ) => (heard.set("hashchange", fn), () => heard.delete("hashchange")),
  };
  const stop = railPlaylists(host as unknown as HostElement, world);
  const draw = () => {
    while (draws.length) draws.splice(0).forEach((d) => d());
    doc.animate();
  };
  draw();
  return {
    host,
    doc,
    heard,
    stop,
    draw,
    set: (next: Partial<Library>) => void (library = { ...library, ...next }),
    go: (to: string) => {
      hash = to;
      heard.get("hashchange")!();
      draw();
    },
    emit: (event: string) => {
      heard.get(event)!();
      draw();
    },
  };
}

const tiles = (host: El) => host.children.filter((n): n is El => typeof (n as El).tag === "string");
const named = (host: El) => tiles(host).map((a) => a.querySelector(".pl-name")!.textContent);

Deno.test("the rail lists the playlists by name, each with one cover (never a mosaic), linking to its page", () => {
  const r = rail([
    pl("Mix", ["a", "b", "c", "a", "b"]),
    pl("Calm", ["c"]),
    pl("abc", ["b"]),
  ]);
  assertEquals(named(r.host), ["abc", "Calm", "Mix"]);
  assertEquals(
    tiles(r.host).map((
      a,
    ) => [
      a.getAttribute("href"),
      a.querySelector(".art")!.getAttribute("class"),
      a.querySelectorAll("img").map((i) => i.getAttribute("src")),
    ]),
    [
      ["#/playlist/abc", "art", ["/covers/r"]],
      ["#/playlist/Calm", "art", []],
      ["#/playlist/Mix", "art", ["/covers/b"]],
    ],
  );
  r.stop();
});

Deno.test("the playlist the address shows is marked, on its page and in its workbench, and the mark follows the address alone", () => {
  const r = rail([pl("Mix", ["a"]), pl("Calm", ["c"])], "#/playlist/Mix/edit");
  const marked = () => tiles(r.host).map((a) => [a.getAttribute("aria-current"), a.getAttribute("data-current")]);
  const first = marked();
  const before = tiles(r.host);
  const changed: unknown[] = [];
  r.doc.recorders.add({ target: r.host, changed: (n) => void changed.push(n) });
  r.go("#/playlist/Calm");
  const moved = marked();
  r.go("#/library/albums");
  const none = [null, null];
  const page = ["page", null];
  assertEquals([first, moved, marked()], [[none, page], [page, none], [none, none]]);
  assertEquals([
    tiles(r.host).every((a, i) => a === before[i]),
    changed.every((n) => before.includes(n as El)),
  ], [true, true]);
  assertEquals([
    playlistAt("#/playlist/Mix"),
    playlistAt("#/playlist/Mix/edit"),
    playlistAt("#/album/Mix"),
    playlistAt(""),
  ], ["Mix", "Mix", null, null]);
  r.stop();
});

Deno.test("a playlists event takes a renamed playlist along and a deleted one away; a tracks event brings the covers", () => {
  const r = rail([pl("Mix", ["a"]), pl("Calm", ["c"])]);
  const calm = tiles(r.host)[0]!;
  r.set({ playlists: [pl("Calm", ["c"]), pl("Mixed", ["a"])] });
  r.emit("playlists");
  const renamed = [named(r.host), tiles(r.host)[0] === calm];
  r.set({ playlists: [pl("Mixed", ["a"])] });
  r.emit("playlists");
  const deleted = named(r.host);
  r.set({ tracks: [], byHash: new Map() });
  r.emit("tracks");
  const none = tiles(r.host)[0]!.querySelectorAll("img").length;
  r.set({ tracks: TRACKS, byHash: new Map(TRACKS.map((t) => [t.hash, t])) });
  r.emit("tracks");
  assertEquals([
    renamed,
    deleted,
    none,
    tiles(r.host)[0]!.querySelectorAll("img").map((i) => i.getAttribute("src")),
  ], [[["Calm", "Mixed"], true], ["Mixed"], 0, ["/covers/b"]]);
  r.stop();
});

Deno.test("a cover that fails to load leaves the tile's placeholder", () => {
  const r = rail([pl("Mix", ["b"])]);
  tiles(r.host)[0]!.querySelector("img")!.fire("error");
  r.draw();
  assertEquals([
    tiles(r.host)[0]!.querySelectorAll("img").length,
    tiles(r.host)[0]!.querySelector(".art")!.textContent,
  ], [0, "M"]);
  r.stop();
});

Deno.test("stopped, the rail lets go of what it heard and draws nothing", () => {
  const r = rail([pl("Mix", ["a"])]);
  assertEquals([...r.heard.keys()].sort(), [
    "hashchange",
    "playlists",
    "tracks",
  ]);
  r.stop();
  r.draw();
  assertEquals([r.heard.size, tiles(r.host).length], [0, 0]);
});
