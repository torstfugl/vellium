// SPDX-License-Identifier: MIT
// An editing host in a document without layout, and the host input that edits it.

import { createDocument, installDOM } from "@vellium/dom";
import { Journal, RECORD_BYTES } from "@vellium/dom/journal";
import { installInput } from "../../dist/input.js";

const VOID = new Set(["br", "img", "hr"]);

/** Builds the small markup the editing tests use: quoted attributes and no entities. */
function parseInto(document, parent, markup) {
  const open = [parent];
  for (const [token, close, name, attributes, text] of markup.matchAll(/<(\/?)([a-z0-9]+)([^>]*)>|([^<]+)/g)) {
    const top = open[open.length - 1];
    if (text !== undefined) top.append(text.replaceAll("&nbsp;", " "));
    else if (close) open.pop();
    else {
      const element = top.appendChild(document.createElement(name));
      for (const [, key, value] of attributes.matchAll(/([a-z]+)="([^"]*)"/g)) element.setAttribute(key, value);
      if (!VOID.has(name) && token) open.push(element);
    }
  }
}

/** `markup` marks the caret with |, or the selection with [ and ]. With `journal` the document has one. */
export function editor(markup, { state = "true", os = "windows", journal = false } = {}) {
  let document;
  if (journal) {
    document = createDocument(new Journal(buffer => new DataView(buffer).getUint32(0, true) / RECORD_BYTES));
    document.appendChild(document.createElement("html")).append(document.createElement("head"), document.createElement("body"));
  }
  document = installDOM({}, document, { url: "https://app.test/" });
  const host = document.body.appendChild(document.createElement("div"));
  host.contentEditable = state;
  // The engine's own style sheet, which is not here, says this.
  if (state === "plaintext-only") host.setAttribute("style", "white-space: pre-wrap");
  parseInto(document, host, markup);
  const marks = {};
  const walk = node => {
    if (node.nodeType !== 3) return [...node.childNodes].forEach(walk);
    for (const mark of "[]|") {
      const at = node.data.indexOf(mark);
      if (at < 0) continue;
      node.data = node.data.slice(0, at) + node.data.slice(at + 1);
      marks[mark] = [node, at];
      if (node.data !== "") continue;
      marks[mark] = [node.parentNode, [...node.parentNode.childNodes].indexOf(node)];
      node.remove();
    }
  };
  walk(host);
  host.focus();
  const selection = document.getSelection();
  if (marks["|"]) selection.collapse(...marks["|"]);
  else selection.setBaseAndExtent(...marks["["], ...marks["]"]);

  const input = installInput(document, { os, inputResult() {} });
  let id = 0;
  const send = (type, fields) => input({ id: ++id, target: 0, related: 0, time: id, cancelable: true, type, fields });
  const keyFields = (name, modifiers) => ({ key: name, code: "", location: 0, repeat: false, isComposing: false,
    altKey: false, ctrlKey: false, metaKey: false, shiftKey: false, ...modifiers });
  const down = (name, modifiers = {}) => send("keydown", keyFields(name, modifiers));
  const key = (name, modifiers = {}) => {
    down(name, modifiers);
    send("keyup", keyFields(name, modifiers));
  };
  const ime = (kind, text = "", range = null) => send("ime", { kind, text, selection: range });
  const path = (node, offset) => {
    const steps = [];
    for (let at = node; at !== host; at = at.parentNode) steps.unshift([...at.parentNode.childNodes].indexOf(at));
    return `${node.nodeType === 3 ? "#" : ""}${steps.join("/")}:${offset}`;
  };
  const caret = () => {
    const { anchorNode, anchorOffset, focusNode, focusOffset, isCollapsed } = selection;
    return path(anchorNode, anchorOffset) + (isCollapsed ? "" : `~${path(focusNode, focusOffset)}`);
  };
  return { document, host, selection, down, key, ime, path, caret };
}

/** Each event an edit sends, as `type inputType data`. */
export function record({ host, document }) {
  const events = [];
  const describe = event => [event.type, event.inputType, event.data].filter(part => part !== undefined)
    .map(part => part === null ? "null" : part).join(" ");
  for (const type of ["keydown", "keypress", "beforeinput", "input", "compositionstart", "compositionupdate", "compositionend"]) {
    host.addEventListener(type, event => events.push(describe(event)));
  }
  document.addEventListener("selectionchange", () => events.push("selectionchange"));
  return events;
}
