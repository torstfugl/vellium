// SPDX-License-Identifier: MIT
// Typed text and line breaks in an editing host.

import { childrenOf } from "../document.js";
import type { Element, Node, Text } from "../document.js";
import { newRange, nodeIndex } from "../range.js";
import type { Range } from "../range.js";
import { documentSelection, selectionEdited } from "../selection.js";
import { blockOf, isBlock } from "./copy.js";
import { atLineEdge, deleteSelection, placeholderAt, typingStyle } from "./delete.js";
import { editingState } from "./host.js";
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

/** The line of a position between blocks, in the text that ends there if there is some. */
export function inLine(point: CaretPoint): CaretPoint {
  const [node, offset] = onLine(point);
  const previous = isText(node) ? undefined : childrenOf(node)[offset - 1];
  return isText(previous) ? [previous, previous.length] : [node, offset];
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
  let [node, offset] = typingCaret(range, host);
  const before = isText(node) && offset === 0 ? beside([node, offset], blockOf(node, host), false) : null;
  // The caret after replaced content is reported beside it.
  if (isElement(before) && isAtom(before) && before.localName !== "br" && before.getAttribute("contenteditable") === null) {
    [node, offset] = [before.parentNode!, nodeIndex(before) + 1];
  }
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

/** An empty Text node at a point, inside copies of formatting that is listed from the inside out. */
function styledText(point: CaretPoint, styles: Element[]): [Text, number] {
  const text = styles[0].ownerDocument.createTextNode("");
  let content: Node = text;
  for (const style of styles) {
    const copy = style.cloneNode(false);
    copy.appendChild(content);
    content = copy;
  }
  const [parent, next] = splitText(point);
  parent.insertBefore(content, next);
  return [text, 0];
}

/** The line feed in a Text node of its own that keeps a caret's last line open. */
function feedPlaceholder(point: CaretPoint, host: Element): Text | null {
  const container = blockOf(point[0], host);
  const next = beside(point, container, true);
  if (next === null || isElement(next) || next.node.data !== "\n" || editingState(host) === "plaintext-only" ||
      !atLineEdge(point, container, false) || beside([next.node, 1], container, true) !== null) return null;
  return next.node;
}

/**
 * Put one line of text in place of a range, in the Text node it continues,
 * and leave the caret after it. Returns where the text starts.
 */
export function insertText(range: Range, host: Element, data: string): [Text, number] {
  const styles = range.collapsed ? typingStyle(host) : [];
  const point = typingPoint(range, host);
  const placeholder = range.collapsed ? placeholderAt(point, blockOf(point[0], host)) : null;
  const feed = range.collapsed && placeholder === null ? feedPlaceholder(point, host) : null;
  let [text, at] = styles.length === 0 ? textAt(point) : styledText(point, styles);
  const start = range.collapsed ? dropHiddenSpaces(text, at, host) : at;
  const end = start + data.length;
  placeholder?.remove();
  if (range.startContainer === text && range.endContainer === text) {
    text.replaceData(start, range.endOffset - range.startOffset, data);
  } else {
    text.insertData(start, data);
    if (!range.collapsed) {
      range.setStart(text, end);
      deleteSelection(range, host, false);
      const next = text.nextSibling;
      if (text.length === data.length && isText(next)) {
        // Nothing is left of the first node, so Chromium types in the one after it. An
        // editor that joins the two would otherwise end a composition here.
        next.insertData(0, data);
        text.remove();
        text = next;
      } else {
        // The text is the last change, as in Chromium, which deletes first. ProseMirror
        // takes the node that changed last for the one that is composed in.
        text.replaceData(start, data.length, data);
      }
    }
  }
  if (feed === text) text.deleteData(end, 1);
  else feed?.remove();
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

/** A point at the start of inline elements, or at their end, moved out of them. */
export function outsideInline(point: CaretPoint, block: Element, end: boolean): CaretPoint {
  let [node, offset] = point;
  while (node !== block && (end ? offset === (isText(node) ? node.length : childrenOf(node).length) : offset === 0)) {
    [node, offset] = [node.parentNode!, nodeIndex(node) + (end ? 1 : 0)];
  }
  return [node, offset];
}

/** Where a line breaks: after the text before the caret, but outside a link that ends there. */
function breakPoint(point: CaretPoint, block: Element): CaretPoint {
  if (isText(point[0]) && point[1] !== 0 && point[1] !== point[0].length) return point;
  const before = beside(point, block, false);
  if (before === null) return point;
  if (isElement(before) || atLineEdge(point, block, false)) return outsideInline(point, block, false);
  const edge = linkEdge(before.node, before.offset + 1);
  return edge !== null && edge.end ? [edge.link.parentNode!, nodeIndex(edge.link) + 1] : [before.node, before.offset + 1];
}

/** Break the line at a collapsed selection, with an LF in its own Text node or with a BR. */
export function insertLineBreak(host: Element, lineFeed: boolean): void {
  const selection = documentSelection(host.ownerDocument);
  const caret = onLine([selection.anchorNode!, selection.anchorOffset]);
  const container = blockOf(caret[0], host);
  const point = breakPoint(caret, container);
  const { ownerDocument } = host;
  // Chromium puts a BR where a preserved line starts, though not in plain text.
  if (lineFeed && editingState(host) !== "plaintext-only" && atLineEdge(caret, container, false)) lineFeed = false;
  const lineBreak = (): Node => lineFeed ? ownerDocument.createTextNode("\n") : ownerDocument.createElement("br");
  // The last break in a block shows only when another one follows it.
  const last = beside(point, container, true);
  const open = last === null || isElement(last) && isBlock(last);
  const [parent, next] = splitText(point);
  const inserted = parent.insertBefore(lineBreak(), next);
  if (open) parent.insertBefore(lineBreak(), next);
  const following = beside([parent, nodeIndex(inserted) + 1], container, true);
  if (following !== null && !isElement(following)) {
    settleSpaces(following.node, following.offset, host);
    selection.collapse(following.node, following.offset);
    // The caret passed the break and came back to where it was in its node.
    selectionEdited(ownerDocument);
  } else selection.collapse(parent, nodeIndex(inserted) + 1);
}
