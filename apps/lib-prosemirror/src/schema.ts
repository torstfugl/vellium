// SPDX-License-Identifier: MIT
import { Schema } from "prosemirror-model";

// Paragraphs, a heading, nested lists, three marks and an inline atom.
export const schema = new Schema({
  nodes: {
    doc: { content: "block+" },
    paragraph: { content: "inline*", group: "block", parseDOM: [{ tag: "p" }], toDOM: () => ["p", 0] },
    heading: { content: "inline*", group: "block", defining: true, parseDOM: [{ tag: "h1" }, { tag: "h2" }], toDOM: () => ["h2", 0] },
    bullet_list: { content: "list_item+", group: "block", parseDOM: [{ tag: "ul" }], toDOM: () => ["ul", 0] },
    list_item: { content: "paragraph block*", defining: true, parseDOM: [{ tag: "li" }], toDOM: () => ["li", 0] },
    mention: {
      attrs: { name: {} },
      group: "inline",
      inline: true,
      atom: true,
      parseDOM: [{ tag: "span[data-mention]", getAttrs: (dom) => ({ name: dom.getAttribute("data-mention") }) }],
      toDOM: (node) => ["span", { class: "mention", "data-mention": node.attrs.name }, `@${node.attrs.name}`],
    },
    hard_break: { group: "inline", inline: true, selectable: false, parseDOM: [{ tag: "br" }], toDOM: () => ["br"] },
    text: { group: "inline" },
  },
  marks: {
    strong: { parseDOM: [{ tag: "strong" }, { tag: "b" }], toDOM: () => ["strong", 0] },
    em: { parseDOM: [{ tag: "em" }, { tag: "i" }], toDOM: () => ["em", 0] },
    link: {
      attrs: { href: {} },
      inclusive: false,
      parseDOM: [{ tag: "a[href]", getAttrs: (dom) => ({ href: dom.getAttribute("href") }) }],
      toDOM: (mark) => ["a", { href: mark.attrs.href }, 0],
    },
  },
});
