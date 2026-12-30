// SPDX-License-Identifier: MIT

// Runs the real DOMPurify against vellium-dom. The expected output is what
// DOMPurify returns in the pinned Chromium.

import assert from "node:assert/strict";
import test from "node:test";
import createDOMPurify from "dompurify";
import { window } from "./fixtures/parsing-window.js";
// Inputs and the output DOMPurify 3.5.0 gives for each in Chromium 159.
import payloads from "./fixtures/dompurify-payloads.json" with { type: "json" };

test("DOMPurify is supported and sanitises XSS payloads exactly as it does in Chromium", () => {
  const global = window();
  const DOMPurify = createDOMPurify(global);
  assert.equal(DOMPurify.isSupported, true);
  for (const [input, expected] of payloads) assert.equal(DOMPurify.sanitize(input), expected, input);
});

test("DOMPurify's hooks, removal log and DOM results match Chromium's", () => {
  const global = window();
  const DOMPurify = createDOMPurify(global);
  DOMPurify.addHook("uponSanitizeAttribute", (_node, event) => { if (event.attrName === "data-drop") event.keepAttr = false; });
  const fragment = DOMPurify.sanitize("<p data-keep=1 data-drop=2 onclick=x>a<script>b</script></p>", { RETURN_DOM_FRAGMENT: true });
  assert.deepEqual(DOMPurify.removed.map(item => item.element?.localName ?? item.attribute?.name), ["onclick", "data-drop", "script"]);
  assert(DOMPurify.removed[0].attribute instanceof global.Attr);
  assert(fragment instanceof global.DocumentFragment);
  assert.notEqual(fragment.ownerDocument, global.document, "the fragment stays in DOMPurify's inert document");
  assert.equal(fragment.ownerDocument.defaultView, null);
  assert.equal(fragment.firstChild.outerHTML, "<p data-keep=\"1\">a</p>");
  const body = DOMPurify.sanitize("<em>hi</em><img src=x onerror=1>", { RETURN_DOM: true });
  assert.equal(body.outerHTML, "<body><em>hi</em><img src=\"x\"></body>");
  global.document.body.append(...body.childNodes);
  assert.equal(global.document.body.innerHTML, "<em>hi</em><img src=\"x\">");
  assert.equal(global.document.body.lastChild.ownerDocument, global.document);
});
