import test from "node:test";
import assert from "node:assert/strict";
import { handle, parseKeys } from "../src/index.js";

const env = { API_KEYS: JSON.stringify({ Mapbox: "pk.abc-1_2", "bad key": "has space", n: 5 }) };
const get = (path, headers = { "user-agent": "osm-gpui/0.1" }, method = "GET") =>
  handle(new Request(`https://editorapikey.mapki.com${path}`, { method, headers }), env);

test("serves the key as plain text", async () => {
  const r = await get("/Mapbox");
  assert.equal(r.status, 200);
  assert.match(r.headers.get("content-type"), /^text\/plain/);
  assert.equal(await r.text(), "pk.abc-1_2");
});

test("unknown ids and prototype names are 404", async () => {
  for (const p of ["/nope", "/", "/__proto__", "/constructor", "/a/b"]) {
    assert.equal((await get(p)).status, 404, p);
  }
});

test("keys that are not tokens are never served", async () => {
  assert.equal((await get("/bad%20key")).status, 404);
  assert.equal((await get("/n")).status, 404);
});

test("requires a User-Agent and only allows GET/HEAD", async () => {
  assert.equal((await get("/Mapbox", {})).status, 400);
  assert.equal((await get("/Mapbox", { "user-agent": "x" }, "POST")).status, 405);
  assert.equal((await get("/Mapbox", { "user-agent": "x" }, "HEAD")).status, 200);
});

test("a malformed secret serves nothing", async () => {
  assert.deepEqual(parseKeys("{not json"), {});
  assert.deepEqual(parseKeys("[1]"), {});
  assert.deepEqual(parseKeys(undefined), {});
});
