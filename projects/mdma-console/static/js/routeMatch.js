// The hash router's pure parts: splitting a location hash, and matching its parts against a route
// pattern's segments. core.js holds the routes and renders; this only answers. Tested in
// tests-js/routeMatch.test.js.

/**
 * The parameters when `parts` match the pattern segments `segs` ("album/:name".split("/")), else
 * null. ":x" takes any non-empty part as params.x; ":x?" may also be absent or empty; any other
 * segment must equal its part. More parts than segments do not match.
 */
export function match(segs, parts) {
  const params = {};
  for (let i = 0; i < segs.length; i++) {
    const s = segs[i];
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

const decode = (s) => {
  try {
    return decodeURIComponent(s);
  } catch (e) {
    return s;
  }
};

/** Split a location hash into path parts and query. "#/library/tracks?focus&q=a%20b" -> parts + query. */
export function parseHash(hash) {
  const raw = (hash || "#/home").replace(/^#\/?/, "");
  const [path, qs] = raw.split("?");
  const parts = path.split("/").map(decode);
  const query = {};
  for (const kv of (qs || "").split("&").filter(Boolean)) {
    const [k, v] = kv.split("=");
    query[decode(k)] = v === undefined ? true : decode(v);
  }
  return { parts, query };
}
