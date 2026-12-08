// The hash router's pure parts: splitting a location hash and matching it against a route pattern.
import { parseHash, match } from "../static/js/routeMatch.js";

function same(actual, expected) {
  const [a, e] = [JSON.stringify(actual), JSON.stringify(expected)];
  if (a !== e) throw new Error("expected " + e + ", got " + a);
}

const segs = (pattern) => pattern.split("/");

Deno.test("parseHash: path parts and no query", () => {
  same(parseHash("#/album/Blue"), { parts: ["album", "Blue"], query: {} });
  same(parseHash("#album/Blue"), { parts: ["album", "Blue"], query: {} });
});

Deno.test("parseHash: no hash is home", () => {
  same(parseHash(""), { parts: ["home"], query: {} });
  same(parseHash(undefined), { parts: ["home"], query: {} });
});

Deno.test("parseHash: parts and query values are decoded; a key without a value is true", () => {
  same(parseHash("#/library/tracks?focus&q=a%20b"), { parts: ["library", "tracks"], query: { focus: true, q: "a b" } });
  same(parseHash("#/playlist/Late%20night"), { parts: ["playlist", "Late night"], query: {} });
});

Deno.test("parseHash: a broken escape is kept as it is", () => {
  same(parseHash("#/album/100%"), { parts: ["album", "100%"], query: {} });
  same(parseHash("#/x?q=%E0"), { parts: ["x"], query: { q: "%E0" } });
});

Deno.test("match: literal segments must be equal; parameters take the part", () => {
  same(match(segs("album/:name"), ["album", "Blue"]), { name: "Blue" });
  same(match(segs("album/:name"), ["artist", "Blue"]), null);
  same(match(segs("home"), ["home"]), {});
});

Deno.test("match: a required part that is missing or empty does not match", () => {
  same(match(segs("album/:name"), ["album"]), null);
  same(match(segs("album/:name"), ["album", ""]), null);
  same(match(segs("home"), [""]), null);
});

Deno.test("match: an optional parameter may be absent or empty", () => {
  same(match(segs("library/:tab?"), ["library"]), {});
  same(match(segs("library/:tab?"), ["library", ""]), {});
  same(match(segs("library/:tab?"), ["library", "albums"]), { tab: "albums" });
});

Deno.test("match: more parts than the pattern has segments do not match", () => {
  same(match(segs("playlist/:name"), ["playlist", "a", "edit"]), null);
  same(match(segs("playlist/:name/edit"), ["playlist", "a", "edit"]), { name: "a" });
});

Deno.test("match: a last segment *rest takes every part from there on, joined by /", () => {
  same(match(segs("ext/:pkg/:id/*rest"), ["ext", "mdma-usb", "drives"]), { pkg: "mdma-usb", id: "drives", rest: "" });
  same(match(segs("ext/:pkg/:id/*rest"), ["ext", "mdma-usb", "drives", "sda1"]), { pkg: "mdma-usb", id: "drives", rest: "sda1" });
  same(match(segs("ext/:pkg/:id/*rest"), ["ext", "mdma-usb", "drives", "sda1", "x"]), { pkg: "mdma-usb", id: "drives", rest: "sda1/x" });
  same(match(segs("ext/:pkg/:id/*rest"), ["ext", "mdma-usb"]), null);
  same(match(segs("ext/:pkg/:id/*rest"), ["library", "a", "b"]), null);
});
