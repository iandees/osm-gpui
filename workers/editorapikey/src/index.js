// Editor API key server: the same protocol as JOSM's `/mapkey/<imageryId>`.
//
//   GET /<imageryId>  ->  200 text/plain, body is the API key
//                         404 when no key is configured for that id
//
// Imagery ids are the Editor Layer Index ids (`Mapbox`, `tf-cycle`, ...). The
// keys live in the `API_KEYS` secret as a JSON object, `{"Mapbox": "pk...."}`,
// so they never sit in the repository. Set it with:
//
//   wrangler secret put API_KEYS
//
// The keys are registered to the OSM editor community; this worker exists so
// editors can fetch them at run time instead of shipping them in a binary, and
// so a leaked or over-quota key can be rotated in one place.

const KEY_PATTERN = /^[A-Za-z0-9._~-]{1,512}$/;
const ID_PATTERN = /^[A-Za-z0-9._~-]{1,100}$/;

function text(status, body, extra = {}) {
  return new Response(body, {
    status,
    headers: { "content-type": "text/plain; charset=utf-8", ...extra },
  });
}

/** Parse the secret; a malformed one serves nothing rather than crashing. */
export function parseKeys(raw) {
  try {
    const parsed = JSON.parse(raw ?? "{}");
    if (parsed === null || typeof parsed !== "object" || Array.isArray(parsed)) return {};
    return Object.fromEntries(
      Object.entries(parsed).filter(([, v]) => typeof v === "string" && KEY_PATTERN.test(v)),
    );
  } catch {
    return {};
  }
}

export async function handle(request, env) {
  if (request.method !== "GET" && request.method !== "HEAD") {
    return text(405, "method not allowed\n", { allow: "GET, HEAD" });
  }
  // Editors identify themselves (JOSM, iD, osm-gpui/x.y); that is how the
  // providers can tell which tools their key is serving. Require one.
  if (!request.headers.get("user-agent")) {
    return text(400, "a User-Agent identifying your editor is required\n");
  }

  let id;
  try {
    id = decodeURIComponent(new URL(request.url).pathname.slice(1));
  } catch {
    return text(400, "bad id\n");
  }
  if (!ID_PATTERN.test(id)) return text(404, "not found\n");

  const keys = parseKeys(env.API_KEYS);
  if (!Object.hasOwn(keys, id)) return text(404, "not found\n");

  return text(200, keys[id], { "cache-control": "public, max-age=3600" });
}

export default {
  fetch: (request, env) => handle(request, env),
};
