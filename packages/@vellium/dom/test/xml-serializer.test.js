// SPDX-License-Identifier: MIT

import assert from "node:assert/strict";
import test from "node:test";
import * as dom from "@vellium/dom";

const SVG = "http://www.w3.org/2000/svg", XLINK = "http://www.w3.org/1999/xlink";

test("XMLSerializer declares the namespaces an SVG needs outside its document", () => {
  const global = {};
  const document = dom.installDOM(global);
  const serializer = new global.XMLSerializer();
  const svg = document.createElementNS(SVG, "svg");
  const use = svg.appendChild(document.createElementNS(SVG, "use"));
  use.setAttributeNS(XLINK, "xlink:href", "#a");
  svg.appendChild(document.createElementNS(SVG, "text")).textContent = "1 < 2 &  ";
  assert.equal(serializer.serializeToString(svg),
    `<svg xmlns="${SVG}"><use xmlns:xlink="${XLINK}" xlink:href="#a"/><text>1 &lt; 2 &amp;  </text></svg>`);

  const html = document.createElement("div");
  html.setAttribute("title", 'a"\n');
  html.append(document.createElement("br"), document.createElement("p"), document.createComment("note"), svg);
  assert.equal(serializer.serializeToString(html),
    `<div xmlns="http://www.w3.org/1999/xhtml" title="a&quot;&#10;"><br /><p></p><!--note--><svg xmlns="${SVG}">` +
    `<use xmlns:xlink="${XLINK}" xlink:href="#a"/><text>1 &lt; 2 &amp;  </text></svg></div>`);
  assert.throws(() => serializer.serializeToString({}), TypeError);
});

test("prefixes are kept, reset and generated as namespaces change", () => {
  const global = {};
  const document = dom.installDOM(global);
  const serialize = node => new global.XMLSerializer().serializeToString(node);
  const root = document.createElementNS("urn:a", "p:root");
  root.appendChild(document.createElementNS(null, "plain"));
  root.appendChild(document.createElementNS("urn:a", "p:child")).setAttributeNS("urn:b", "name", "v");
  assert.equal(serialize(root), '<p:root xmlns:p="urn:a"><plain/><p:child xmlns:ns1="urn:b" ns1:name="v"/></p:root>');
});
