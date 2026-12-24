// SPDX-License-Identifier: MIT
import { Schema } from "prosemirror-model";

const id = { default: null };
const block = (tag, extra) => ({ content: "inline*", group: "block", attrs: { id }, parseDOM: [{ tag }],
  toDOM: node => [tag, { "data-id": node.attrs.id }, 0], ...extra });

export const schema = new Schema({
  nodes: {
    doc: { content: "block+" },
    paragraph: block("p"),
    heading: block("h2", { defining: true }),
    blockquote: { content: "block+", group: "block", defining: true, parseDOM: [{ tag: "blockquote" }], toDOM: () => ["blockquote", 0] },
    bullet_list: { content: "list_item+", group: "block", parseDOM: [{ tag: "ul" }], toDOM: () => ["ul", 0] },
    list_item: { content: "paragraph block*", defining: true, parseDOM: [{ tag: "li" }], toDOM: () => ["li", 0] },
    task: { content: "inline*", group: "block", attrs: { id, done: { default: false } },
      parseDOM: [{ tag: "div.task" }], toDOM: () => ["div", { class: "task" }, 0] },
    code_block: { content: "text*", marks: "", group: "block", code: true, defining: true, attrs: { id, language: { default: "js" } },
      parseDOM: [{ tag: "pre", preserveWhitespace: "full" }], toDOM: () => ["pre", ["code", 0]] },
    text: { group: "inline" },
  },
  marks: {
    strong: { parseDOM: [{ tag: "strong" }], toDOM: () => ["strong", 0] },
    em: { parseDOM: [{ tag: "em" }], toDOM: () => ["em", 0] },
    code: { parseDOM: [{ tag: "code" }], toDOM: () => ["code", 0] },
    link: { attrs: { href: {} }, inclusive: false, parseDOM: [{ tag: "a[href]" }], toDOM: mark => ["a", { href: mark.attrs.href }, 0] },
  },
});

const words = ("the note keeps what we said about paper light and how a page is set so that every line can be read "
  + "without effort while people write new words into it and move the old ones around").split(" ");

/** A note of `count` blocks. Every tenth block starts a section. */
export function note(count) {
  const { nodes, marks } = schema;
  let seed = 7;
  const next = below => (seed = (seed * 1103515245 + 12345) & 0x7fffffff) % below;
  const text = length => Array.from({ length }, () => words[next(words.length)]).join(" ");
  const rich = () => [
    schema.text(text(6 + next(14)) + " "), schema.text(text(2), [marks.strong.create()]),
    schema.text(" " + text(4 + next(10)) + " "), schema.text(text(1), [marks.code.create()]),
    schema.text(" " + text(3) + " "), schema.text(text(2), [marks.link.create({ href: "https://example.com/" })]),
    schema.text(" " + text(2 + next(8)) + "."),
  ];
  const blocks = [];
  for (let index = 0; index < count; index++) {
    const id = "b" + index;
    const kind = index % 10;
    if (kind === 0) blocks.push(nodes.heading.create({ id }, schema.text(text(4))));
    else if (kind === 3) blocks.push(nodes.bullet_list.create(null, [0, 1, 2].map(() => nodes.list_item.create(null, nodes.paragraph.create({ id }, rich())))));
    else if (kind === 6) blocks.push(nodes.task.create({ id, done: index % 20 === 6 }, schema.text(text(8))));
    else if (kind === 8) blocks.push(nodes.blockquote.create(null, nodes.paragraph.create({ id }, rich())));
    else if (index % 50 === 9) blocks.push(nodes.code_block.create({ id }, schema.text("const a = 1;\nconst b = a + 1;\nreturn b;")));
    else blocks.push(nodes.paragraph.create({ id }, rich()));
  }
  return nodes.doc.create(null, blocks);
}
