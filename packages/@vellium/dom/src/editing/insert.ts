// SPDX-License-Identifier: MIT
// Typed text and line breaks in an editing host.

import { childrenOf } from "../document.js";
import type { Element, Node, Text } from "../document.js";
import { newRange, nodeIndex } from "../range.js";
import type { Range } from "../range.js";
import { documentSelection } from "../selection.js";
import { blockOf, isBlock } from "./copy.js";
import { atLineEdge, deleteSelection, placeholderAt } from "./delete.js";
import { beside, dropHiddenSpaces, isAtom, isElement, isLineBreak, isText, settleSpaces } from "./text.js";
import type { CaretPoint } from "./text.js";

/** A position between blocks belongs to the line that a caret there shows on. */
export function onLine([node, offset]: CaretPoint): CaretPoint {
  for (;;) {
    if (isText(node)) return [node, offset];
    const children = childrenOf(node);
    const next = children[offset];
    const previous = children[offset - 1];
    if (isElement(next) && isBlock(next) && !isAtom(next)) [node, offset] = [next, 0];
    else if (next === undefined && isElement(previous) && isBlock(previous) && !isAtom(previous)) {
      const { length } = childrenOf(previous);
      // The break at a block's end has no line after it.
      [node, offset] = [previous, isLineBreak(previous.lastChild) ? length - 1 : length];
    } else return [node, offset];
  }
}

/** The link that text at its edge stays out of, as typing in Chromium does. */
function linkEdge(text: Text, offset: number): { link: Element; end: boolean } | null {
  const end = offset === text.length;
  if (!end && offset !== 0) return null;
  let node: Node = text;
  while (!isElement(node) || node.localName !== "a" || !node.hasAttribute("href")) {
    if (isElement(node) && isBlock(node) || (end ? node.nextSibling : node.previousSibling) !== null) return null;
    if (node.parentNode === null) return null;
    node = node.parentNode;
  }
  return { link: node, end };
}

/** The caret that typing acts on: in the Text node of the character before it, or else the one after. */
function typingCaret(range: Range, host: Element): CaretPoint {
  const point: CaretPoint = [range.startContainer, range.startOffset];
  if (!range.collapsed) {
    // Text typed over a selection takes the place of its first character.
    const first = beside(point, blockOf(point[0], host), true);
    if (first !== null && !isElement(first) && range.comparePoint(first.node, first.offset + 1) === 0) return [first.node, first.offset];
  }
  const at = onLine(point);
  const container = blockOf(at[0], host);
  const before = beside(at, container, false);
  // A line feed ends the line before the caret's.
  const broken = isText(at[0]) && atLineEdge(at, container, false);
  if (before !== null && !isElement(before) && !broken) return [before.node, before.offset + 1];
  if (isText(at[0])) return at;
  const after = beside(at, container, true);
  // Text after replaced content joins only the node right beside it.
  return after !== null && !isElement(after) && (before === null || after.node.parentNode === at[0]) ? [after.node, after.offset] : at;
}

/** What typed text replaces, as its beforeinput event reports it. */
export function typingRange(range: Range, host: Element): Range {
  const { ownerDocument } = host;
  const [node, offset] = typingCaret(range, host);
  return range.collapsed ? newRange(ownerDocument, node, offset, node, offset) :
    newRange(ownerDocument, node, offset, range.endContainer, range.endOffset);
}

/** Where typed text goes, which at the edge of a link is outside it. */
function typingPoint(range: Range, host: Element): CaretPoint {
  const point = typingCaret(range, host);
  const edge = range.collapsed && isText(point[0]) ? linkEdge(point[0], point[1]) : null;
  if (edge === null) return point;
  const { link, end } = edge;
  const sibling = end ? link.nextSibling : link.previousSibling;
  return isText(sibling) ? [sibling, end ? 0 : sibling.length] : [link.parentNode!, nodeIndex(link) + (end ? 1 : 0)];
}

/** The Text node at a point, with an empty one put there if it has none. */
function textAt([node, offset]: CaretPoint): [Text, number] {
  if (isText(node)) return [node, offset];
  const text = node.ownerDocument!.createTextNode("");
  node.insertBefore(text, childrenOf(node)[offset] ?? null);
  return [text, 0];
}

/**
 * Put one line of text in place of a range, in the Text node it continues,
 * and leave the caret after it. Returns where the text starts.
 */
export function insertText(range: Range, host: Element, data: string): [Text, number] {
  const point = typingPoint(range, host);
  const placeholder = range.collapsed ? placeholderAt(point, blockOf(point[0], host)) : null;
  const [text, at] = textAt(point);
  const start = range.collapsed ? dropHiddenSpaces(text, at, host) : at;
  const end = start + data.length;
  if (range.startContainer === text && range.endContainer === text) {
    text.replaceData(start, range.endOffset - range.startOffset, data);
  } else {
    text.insertData(start, data);
    if (!range.collapsed) {
      range.setStart(text, end);
      deleteSelection(range, host, false);
    }
  }
  placeholder?.remove();
  settleSpaces(text, end, host);
  if (/\S/.test(data)) settleSpaces(text, start, host);
  documentSelection(host.ownerDocument).collapse(text, end);
  return [text, start];
}

/** Split a Text node at a caret, so that a node can go between the parts. */
export function splitText([node, offset]: CaretPoint): [Node, Node | null] {
  if (!isText(node)) return [node, childrenOf(node)[offset] ?? null];
  if (offset === 0) return [node.parentNode!, node];
  if (offset === node.length) return [node.parentNode!, node.nextSibling];
  return [node.parentNode!, node.splitText(offset)];
}

/** Break the line at a collapsed selection, with an LF in its own Text node or with a BR. */
export function insertLineBreak(host: Element, lineFeed: boolean): void {
  const selection = documentSelection(host.ownerDocument);
  const point = onLine([selection.anchorNode!, selection.anchorOffset]);
  const container = blockOf(point[0], host);
  const { ownerDocument } = host;
  const lineBreak = (): Node => lineFeed ? ownerDocument.createTextNode("\n") : ownerDocument.createElement("br");
  // The last break in a block shows only when another one follows it.
  const last = beside(point, container, true);
  const open = last === null || isElement(last) && isBlock(last);
  const [parent, next] = splitText(point);
  const inserted = parent.insertBefore(lineBreak(), next);
  if (open) parent.insertBefore(lineBreak(), next);
  const following = inserted.nextSibling;
  if (isText(following)) selection.collapse(following, 0);
  else selection.collapse(parent, nodeIndex(inserted) + 1);
}
