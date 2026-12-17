// SPDX-License-Identifier: MIT

import assert from "node:assert/strict";
import test from "node:test";
import { createDocument, installDocumentBindings, installDOM } from "@vellium/dom";
import { installFrameNetwork } from "../dist/document.js";
import { Journal, RECORD_BYTES } from "@vellium/dom/journal";

// Bundlers such as Vite preload a lazy chunk's CSS with a <link rel=stylesheet>
// and wait for its load or error event before importing the chunk. The engine
// double answers SheetLoaded (query kind 13) from a queue, in query order.
function setup(answers, bindings = {}) {
  const global = {};
  const journal = new Journal(buffer => new DataView(buffer).getUint32(0, true) / RECORD_BYTES);
  const doc = createDocument(journal);
  installDOM(global, doc, { url: "https://app.test/index.html" });
  const root = doc.appendChild(doc.createElement("html"));
  root.append(doc.createElement("head"), doc.createElement("body"));
  journal.flush();
  const tasks = [];
  const queries = [];
  installDocumentBindings(global, doc, {
    query(kind, id) {
      queries.push(kind);
      assert.equal(typeof id, "number");
      return answers.shift();
    },
    postTask(callback) {
      tasks.push(callback);
    },
    ...bindings,
  });
  const run = () => {
    while (tasks.length) tasks.shift()();
  };
  return { doc, run, queries };
}

function link(doc, rel, href, seen) {
  const element = doc.createElement("link");
  element.rel = rel;
  element.href = href;
  for (const type of ["load", "error"]) element.addEventListener(type, () => seen.push([element.getAttribute("href"), type]));
  return element;
}

test("a stylesheet link inserted after load fires load or error from a task", () => {
  const seen = [];
  const { doc, run, queries } = setup([true, false]);
  doc.head.append(
    link(doc, "stylesheet", "/assets/chunk.css", seen),
    link(doc, "stylesheet", "/assets/missing.css", seen),
    link(doc, "icon", "/favicon.svg", seen),
    link(doc, "alternate stylesheet", "/alt.css", seen),
  );
  assert.deepEqual(seen, [], "events wait for a task");
  run();
  assert.deepEqual(seen, [["/assets/chunk.css", "load"], ["/assets/missing.css", "error"]]);
  assert.deepEqual(queries, [13, 13], "only stylesheet links ask the engine");
  assert.equal(doc.getElementsByTagName("link")[0].sheet.href, "https://app.test/assets/chunk.css");
});

test("only the latest href reports, and a removed link reports nothing", () => {
  const seen = [];
  const { doc, run, queries } = setup([true]);
  const element = link(doc, "stylesheet", "/a.css", seen);
  doc.head.appendChild(element);
  element.href = "/b.css";
  const removed = link(doc, "stylesheet", "/c.css", seen);
  doc.head.appendChild(removed);
  removed.remove();
  run();
  assert.deepEqual(seen, [["/b.css", "load"]]);
  assert.deepEqual(queries, [13]);
});

test("a served document fetches a sheet the pack lacks, and checks its type", async () => {
  const seen = [], requests = [];
  const { doc, run, queries } = setup([false, false, false, true], { servedOrigin: true });
  const files = {
    "https://app.test/assets/lazy.css": { ok: true, type: "text/css; charset=utf-8" },
    "https://app.test/page": { ok: true, type: "text/html" },
    "https://app.test/gone.css": { ok: false, type: "text/css" },
  };
  installFrameNetwork(doc, {
    async fetch(url) {
      requests.push(url);
      const { ok, type } = files[url];
      return { ok, headers: new Headers({ "content-type": type }), text: async () => "a { color: red }" };
    },
  });
  doc.head.append(
    link(doc, "stylesheet", "/assets/lazy.css", seen),
    link(doc, "stylesheet", "/page", seen),
    link(doc, "stylesheet", "/gone.css", seen),
  );
  run();
  assert.deepEqual(seen, [], "events wait for the responses");
  await new Promise(resolve => setImmediate(resolve));
  assert.deepEqual(requests, Object.keys(files));
  assert.deepEqual(seen.sort(), [["/assets/lazy.css", "load"], ["/gone.css", "error"], ["/page", "error"]]);
  assert.equal(queries.length, 4, "only a fetched sheet asks the engine again");
});
