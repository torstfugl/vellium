// SPDX-License-Identifier: MIT

/** The list that the engine's `parseFragment` gives for a tree of parsed nodes. */
export function inOrder(nodes) {
  const HTML = "http://www.w3.org/1999/xhtml";
  const element = ({ namespace, localName, prefix }) =>
    namespace === HTML && prefix === null ? [1, localName] : [2, namespace, localName, prefix];
  const attribute = ({ namespace, localName, prefix, value }) =>
    namespace === null && prefix === null ? [localName, value] : [null, namespace, localName, prefix, value];
  return [nodes.length, ...nodes.flatMap(node => {
    switch (node.kind) {
      case "text": return [3, node.value];
      case "comment": return [8, node.value];
      case "doctype": return [10, node.name, node.publicId, node.systemId];
      default: return [...element(node), node.attrs.length, ...node.attrs.flatMap(attribute), ...inOrder(node.children)];
    }
  })];
}
