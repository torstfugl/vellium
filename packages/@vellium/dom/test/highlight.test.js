// SPDX-License-Identifier: MIT

import assert from "node:assert/strict";
import test from "node:test";
import * as dom from "@vellium/dom";
import { Journal } from "@vellium/dom/journal";

test("the engine gets the highlight ranges whenever they move", () => {
  const global = {}, sent = [];
  const journal = new Journal(buffer => new DataView(buffer).getUint32(0, true) / 16);
  const document = dom.installDOM(global, dom.bootstrapDocument(journal, 1, 0, []));
  dom.installDocumentBindings(global, document, {
    query(kind, id, argument) { if (kind === 24) sent.push(JSON.parse(argument)); },
    postTask() {},
  });
  dom.installCSSNamespace(global, { cssSupports: () => true });
  const { CSS, Highlight } = global;
  const root = document.appendChild(document.createElement("html"));
  const text = root.appendChild(document.createTextNode("spelling"));
  const range = document.createRange();
  range.setStart(text, 2);
  range.setEnd(text, 5);
  dom.flushDocument(document);
  assert.deepEqual(sent, [], "nothing is sent while nothing is highlighted");

  CSS.highlights.set("low", new Highlight(range));
  assert.equal(dom.hasPendingRecords(document), true);
  dom.flushDocument(document);
  assert.deepEqual(sent.at(-1).map(([name, , start, , end]) => [name, start, end]), [["low", 2, 5]]);
  assert.equal(dom.hasPendingRecords(document), false);

  text.insertData(0, "mis");
  const high = new Highlight(range);
  high.priority = -1;
  CSS.highlights.set("high", high);
  dom.flushDocument(document);
  assert.deepEqual(sent.at(-1).map(([name, , start, , end]) => [name, start, end]), [["high", 5, 8], ["low", 5, 8]]);

  text.remove();
  dom.flushDocument(document);
  assert.deepEqual(sent.at(-1), [], "ranges outside the document are not painted");
  CSS.highlights.clear();
  assert.throws(() => CSS.highlights.set("x", new Set()), TypeError);
  assert.throws(() => new Highlight("text"), TypeError);
});
