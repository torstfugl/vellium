// SPDX-License-Identifier: MIT

/** The list that the engine's `parseFragment` gives for a tree of parsed nodes. */
export function inOrder(nodes) {
  const name = ({ namespace, localName, prefix }) => [namespace, localName, prefix];
  return [nodes.length, ...nodes.flatMap(node => {
    switch (node.kind) {
      case "text": return [3, node.value];
      case "comment": return [8, node.value];
      case "doctype": return [10, node.name, node.publicId, node.systemId];
      default: return [1, ...name(node), node.attrs.length, ...node.attrs.flatMap(attr => [...name(attr), attr.value]), ...inOrder(node.children)];
    }
  })];
}
