// SPDX-License-Identifier: MIT

import assert from "node:assert/strict";
import test from "node:test";
import { installDOM } from "@vellium/dom";
import { window } from "./fixtures/parsing-window.js";

const HTML = "http://www.w3.org/1999/xhtml";
const SVG = "http://www.w3.org/2000/svg";

function page() {
  const global = {};
  const document = installDOM(global);
  return { global, document };
}

test("the names of an element are read by getters of Element.prototype", () => {
  const { global, document } = page();
  const read = (name, element) => Object.getOwnPropertyDescriptor(global.Element.prototype, name).get.call(element);
  const div = document.createElement("div");
  const use = document.createElementNS(SVG, "s:use");
  assert.deepEqual(["localName", "namespaceURI", "prefix"].map(name => read(name, div)), ["div", HTML, null]);
  assert.deepEqual(["localName", "namespaceURI", "prefix"].map(name => read(name, use)), ["use", SVG, "s"]);
  assert.deepEqual(Object.keys(div), []);
  assert.throws(() => read("localName", document.createTextNode("x")), TypeError);
});

test("role and the ARIA properties reflect their attributes, and null removes one", () => {
  const { document } = page();
  const div = document.createElement("div");
  assert.deepEqual([div.role, div.ariaDisabled, div.ariaLabel, div.ariaValueNow], [null, null, null, null]);
  div.setAttribute("aria-disabled", "true");
  div.ariaValueNow = 4;
  div.role = "slider";
  assert.equal(div.ariaDisabled, "true");
  assert.equal(div.outerHTML, '<div aria-disabled="true" aria-valuenow="4" role="slider"></div>');
  div.ariaDisabled = null;
  div.role = undefined;
  assert.equal(div.outerHTML, '<div aria-valuenow="4"></div>');
  assert.equal(document.createElementNS(SVG, "g").ariaHidden, null);
});

test("isEqualNode compares names, attributes in any order and children", () => {
  const { document } = window();
  const make = html => {
    const host = document.createElement("div");
    host.innerHTML = html;
    return host.firstChild;
  };
  const one = make('<p id="a" class="b">x<b>y</b><!--z--></p>');
  assert.equal(one.isEqualNode(make('<p class="b" id="a">x<b>y</b><!--z--></p>')), true);
  assert.equal(one.isEqualNode(one.cloneNode(true)), true);
  assert.equal(one.isEqualNode(null), false);
  for (const other of ['<p id="a" class="c">x<b>y</b><!--z--></p>', '<p id="a">x<b>y</b><!--z--></p>', '<p id="a" class="b">x<i>y</i><!--z--></p>',
    '<p id="a" class="b">x<b>y</b></p>', '<p id="a" class="b">x<b>y</b><!--w--></p>']) assert.equal(one.isEqualNode(make(other)), false, other);
});

test("a node finds the namespaces its ancestors declare", () => {
  const { document } = page();
  const svg = document.createElementNS(SVG, "s:svg");
  const child = svg.appendChild(document.createElement("div"));
  const text = child.appendChild(document.createTextNode("x"));
  svg.setAttributeNS("http://www.w3.org/2000/xmlns/", "xmlns:q", "urn:q");
  assert.equal(text.lookupNamespaceURI("s"), SVG);
  assert.equal(text.lookupNamespaceURI("q"), "urn:q");
  assert.equal(text.lookupNamespaceURI(null), HTML);
  assert.equal(text.lookupNamespaceURI("none"), null);
  assert.equal(child.lookupPrefix(SVG), "s");
  assert.equal(child.lookupPrefix("urn:q"), "q");
  assert.equal(child.isDefaultNamespace(HTML), true);
  assert.equal(child.isDefaultNamespace(null), false);
  assert.equal(document.createDocumentFragment().lookupNamespaceURI(null), null);
});

test("outerHTML puts the parsed markup in the place of an element", () => {
  const { document } = window();
  const host = document.createElement("div");
  host.innerHTML = "<i>1</i><b>2</b><u>3</u>";
  const old = host.childNodes[1];
  old.outerHTML = "x<p>y</p>";
  assert.equal(host.innerHTML, "<i>1</i>x<p>y</p><u>3</u>");
  assert.equal(old.parentNode, null);
  old.outerHTML = "ignored";
  host.lastChild.outerHTML = "";
  assert.equal(host.innerHTML, "<i>1</i>x<p>y</p>");
  assert.throws(() => { document.documentElement.outerHTML = "<p>"; }, { name: "NoModificationAllowedError" });
});

test("elements have handlers for the events the window system and forms send", () => {
  const { global, document } = page();
  const div = document.createElement("div");
  const seen = [];
  for (const type of ["scroll", "contextmenu", "auxclick", "close", "invalid", "scrollend"]) {
    assert.equal(div["on" + type], null);
    div["on" + type] = event => seen.push(event.type);
    div.dispatchEvent(new global.Event(type));
  }
  assert.deepEqual(seen, ["scroll", "contextmenu", "auxclick", "close", "invalid", "scrollend"]);
});

test("documents, fragments and elements have the members of ParentNode themselves", () => {
  const { global, document } = page();
  const members = ["children", "childElementCount", "firstElementChild", "lastElementChild", "append", "prepend", "replaceChildren"];
  for (const type of [global.Document, global.DocumentFragment, global.Element]) {
    for (const name of members) assert(Object.hasOwn(type.prototype, name), `${type.name} ${name}`);
  }
  const div = document.createElement("div");
  const child = div.appendChild(document.createElement("p"));
  assert.equal(Object.getOwnPropertyDescriptor(global.Element.prototype, "firstElementChild").get.call(div), child);
});

test("script says whether the focus it moves shows a ring", () => {
  const { global, document } = page();
  const state = [];
  const [one, two] = [document.createElement("button"), document.createElement("input")];
  document.body.append(one, two);
  for (const element of [one, two]) element.onfocus = () => state.push(element.localName);
  let read = 0;
  one.focus({ get focusVisible() { read++; return false; } });
  assert.equal(read, 1);
  assert.equal(document.activeElement, one);
  two.focus({ focusVisible: false });
  assert.equal(document.activeElement, two);
  assert.deepEqual(state, ["button", "input"]);
});
