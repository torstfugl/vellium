// SPDX-License-Identifier: MIT

// A window that parses HTML. The parser bindings are parse5 here, where
// vellium-js gives the realm html5ever.

import { createContext, runInContext } from "node:vm";
import { parse, parseFragment } from "parse5";
import { installDocumentBindings, installDOM } from "@vellium/dom";
import { inOrder } from "./fragment.js";

const quirks = { "no-quirks": 0, "limited-quirks": 1, quirks: 2 };

export function parsed(node) {
  switch (node.nodeName) {
    case "#text": return { kind: "text", value: node.value };
    case "#comment": return { kind: "comment", value: node.data };
    case "#documentType": return { kind: "doctype", name: node.name, publicId: node.publicId ?? "", systemId: node.systemId ?? "" };
    default: return {
      kind: "element", namespace: node.namespaceURI, localName: node.tagName, prefix: null,
      attrs: node.attrs.map(({ name, value, namespace, prefix }) => ({ namespace: namespace ?? null, localName: name, prefix: prefix ?? null, value })),
      children: (node.content ?? node).childNodes.map(parsed),
    };
  }
}

/** A window whose HTML parsing goes through parse5, with scripting disabled as DOMParser's is. */
export function window() {
  const context = createContext({});
  const global = runInContext("globalThis", context);
  const document = installDOM(global, undefined, { url: "https://app.test/" });
  installDocumentBindings(global, document, {
    parseFragment: html => inOrder(parseFragment(html).childNodes.map(parsed)),
    parseHtml(html) {
      const tree = parse(html, { scriptingEnabled: false });
      return { quirksMode: quirks[tree.mode], nodes: tree.childNodes.map(parsed) };
    },
    query() { return null; },
    scrollOffset() { return { left: 0, top: 0 }; },
    queryNumber() { return 0; },
    postTask(callback) { callback(); },
  });
  return global;
}
