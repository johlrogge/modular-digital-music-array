// @ts-check
// The hash router's pure parts: splitting a location hash, and matching its parts against a route
// pattern's segments. core.js holds the routes and renders; this only answers. Tested in
// tests-js/routeMatch.test.js.

/**
 * The parameters when `parts` match the pattern segments `segs` ("album/:name".split("/")), else
 * null. ":x" takes any non-empty part as params.x; ":x?" may also be absent or empty; any other
 * segment must equal its part. More parts than segments do not match, unless the last segment is
 * "*x": it takes every part from there on, joined by "/", as params.x ("" when there are none).
 * @param {string[]} segs
 * @param {string[]} parts
 */
export function match(segs, parts) {
  /** @type {Record<string, string>} */
  const params = {};
  for (let i = 0; i < segs.length; i++) {
    const s = segs[i];
    if (s.startsWith("*") && i === segs.length - 1) {
      params[s.slice(1)] = parts.slice(i).join("/");
      return params;
    }
    const optional = s.endsWith("?");
    const name = s.replace(/^:/, "").replace(/\?$/, "");
    if (parts[i] === undefined || parts[i] === "") {
      if (s.startsWith(":") && optional) continue;
      return null;
    }
    if (s.startsWith(":")) params[name] = parts[i];
    else if (s !== parts[i]) return null;
  }
  return parts.length > segs.length ? null : params;
}

/** @param {string} s */
const decode = (s) => {
  try {
    return decodeURIComponent(s);
  } catch (e) {
    return s;
  }
};

/**
 * Split a location hash into path parts and query. "#/library/tracks?focus&q=a%20b" -> parts + query.
 * @param {string | null | undefined} hash
 */
export function parseHash(hash) {
  const raw = (hash || "#/home").replace(/^#\/?/, "");
  const [path, qs] = raw.split("?");
  const parts = path.split("/").map(decode);
  /** @type {Record<string, string | true>} */
  const query = {};
  for (const kv of (qs || "").split("&").filter(Boolean)) {
    const [k, v] = kv.split("=");
    query[decode(k)] = v === undefined ? true : decode(v);
  }
  return { parts, query };
}
