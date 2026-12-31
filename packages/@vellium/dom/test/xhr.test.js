// SPDX-License-Identifier: MIT

import assert from "node:assert/strict";
import test from "node:test";
import { installTransport } from "../dist/transport.js";

/** A realm whose network the test plays. */
function realm(types, more = {}) {
  const starts = [], cancelled = [], global = { setTimeout, clearTimeout, TextDecoder };
  const { dispatch } = installTransport(global, {
    parseURL(input, base) {
      try {
        const { href, origin, username, password } = new URL(input, base);
        return { href, origin, username, password };
      } catch { return undefined; }
    },
    utf8Encode: (text) => new TextEncoder().encode(text),
    utf8Decode: (bytes) => new TextDecoder().decode(bytes),
    base64Encode: (bytes) => Buffer.from(bytes).toString("base64"),
    fetchStart(...args) { starts.push(args); },
    fetchCredit() {},
    fetchCancel(id) { cancelled.push(id); },
    ...more,
  }, () => "https://app.test/", types);
  return { global, starts, cancelled, dispatch, XMLHttpRequest: global.XMLHttpRequest };
}
const head = (headers = []) => ({ url: "https://app.test/a", status: 200, statusText: "OK", headers, redirected: false });
const bytes = (text) => new TextEncoder().encode(text);

test("an upload tells how much has left, and ends once", () => {
  const { XMLHttpRequest, starts, dispatch } = realm();
  const request = new XMLHttpRequest(), log = [];
  for (const type of ["loadstart", "progress", "load", "loadend"]) {
    request.upload.addEventListener(type, ({ loaded, total }) => log.push(`${type} ${loaded}/${total}`));
  }
  request.open("POST", "/a");
  request.send(new Uint8Array(200_000));
  const [id, , , , , , , progress] = starts[0];
  assert.equal(progress, true);
  dispatch([id, "uploaded", 65_536]);
  dispatch([id, "uploaded", 131_072]);
  dispatch([id, "uploaded", 200_000]);
  // A redirect that keeps the body sends it again.
  dispatch([id, "uploaded", 65_536]);
  dispatch([id, "uploaded", 200_000]);
  dispatch([id, "headers", head()]);
  assert.deepEqual(log, ["loadstart 0/200000", "progress 65536/200000", "progress 200000/200000", "load 200000/200000", "loadend 200000/200000"]);
  assert.equal(request.readyState, 2);
});

test("a request whose upload nobody follows does not ask for its progress", () => {
  const { XMLHttpRequest, starts } = realm();
  const request = new XMLHttpRequest();
  request.open("POST", "/a");
  request.send("text");
  assert.equal(starts[0][7], false);
});

test("a name and a password go in a header and not in the address", () => {
  const { XMLHttpRequest, starts } = realm();
  for (const open of [["GET", "https://me:s%20cret@app.test/a"], ["GET", "/a", true, "me", "s cret"]]) {
    const request = new XMLHttpRequest();
    request.open(...open);
    request.send();
  }
  for (const [, url, , headers] of starts) {
    assert.equal(url, "https://app.test/a");
    assert.deepEqual(headers, [["authorization", `Basic ${btoa("me:s cret")}`]]);
  }
});

test("letters that the network splits arrive whole", () => {
  const { XMLHttpRequest, starts, dispatch } = realm();
  const request = new XMLHttpRequest(), whole = bytes("å€");
  request.open("GET", "/a");
  request.send();
  const [id] = starts[0];
  dispatch([id, "headers", head()]);
  dispatch([id, "chunk", whole.slice(0, 1)]);
  assert.equal(request.responseText, "");
  dispatch([id, "chunk", whole.slice(1, 3)]);
  assert.equal(request.responseText, "å");
  dispatch([id, "chunk", whole.slice(3)]);
  dispatch([id, "end", null]);
  assert.equal(request.responseText, "å€");
});

test("a request that is opened again hears nothing of the one before", () => {
  const { XMLHttpRequest, starts, cancelled, dispatch } = realm();
  const request = new XMLHttpRequest();
  request.open("GET", "/a");
  request.send();
  request.open("GET", "/b");
  request.send();
  assert.deepEqual(cancelled, [starts[0][0]]);
  dispatch([starts[0][0], "headers", head()]);
  assert.equal(request.readyState, 1);
  dispatch([starts[1][0], "headers", head()]);
  assert.equal(request.readyState, 2);
});

test("a document refuses to wait for a request, and a worker waits", () => {
  class Document {}
  const page = realm({ Document });
  const refused = new page.XMLHttpRequest();
  refused.open("GET", "/a", false);
  assert.throws(() => refused.send(), { name: "NetworkError" });
  assert.equal(page.starts.length, 0);
  assert.equal("responseXML" in refused, true);

  const worker = realm(undefined, { fetchSync: (...args) => [head([["content-type", "text/plain"]]), bytes(`${args[2]} ${args[1]} ${args[8]}`)] });
  const request = new worker.XMLHttpRequest();
  request.timeout = 50;
  request.open("GET", "/a", false);
  request.send();
  assert.equal(request.responseText, "GET https://app.test/a 50");
  assert.equal("responseXML" in request, false);
});
