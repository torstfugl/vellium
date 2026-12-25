// SPDX-License-Identifier: MIT
// Enter in an editing host.

import { childrenOf } from "../document.js";
import type { Element, Node } from "../document.js";
import { nodeIndex } from "../range.js";
import { documentSelection } from "../selection.js";
import { blockOf, isBlock } from "./copy.js";
import { insertLineBreak, onLine, outsideInline, splitText } from "./insert.js";
import { beside, hasContent, isElement, isLineBreak, isText, settleSpaces } from "./text.js";
import type { CaretPoint } from "./text.js";

// Enter breaks the line in these instead of splitting them.
const unsplit = new Set(["caption", "form", "pre", "table", "td", "th"]);
const heading = /^h[1-6]$/;

function copyOf(element: Element): Element {
  const copy = element.cloneNode(false) as Element;
  copy.removeAttribute("id");
  return copy;
}

const isItem = (element: Element | null): element is Element => element?.localName === "li";
const isList = (element: Element | null): element is Element => element !== null && /^[ou]l$/.test(element.localName);

/** The block Enter splits: the list item that a lone paragraph fills, or the block itself. */
function splitTarget(block: Element, host: Element): Element {
  const parent = block.parentElement;
  return block !== host && parent !== host && isItem(parent) && parent.firstElementChild === block ? parent : block;
}

/** Enter in an empty item ends its list there, one level up. */
function leaveList(item: Element, host: Element): void {
  const list = item.parentElement!;
  const outer = list.parentElement!;
  const nested = isItem(outer) && outer !== host;
  const line = host.ownerDocument.createElement(nested ? "li" : "div");
  line.append(host.ownerDocument.createElement("br"));
  const after = [...childrenOf(list)].slice(nodeIndex(item) + 1);
  const place = nested ? outer : list;
  place.parentNode!.insertBefore(line, place.nextSibling);
  if (after.some(hasContent)) {
    const rest = copyOf(list);
    rest.append(...after);
    if (nested) line.append(rest);
    else line.parentNode!.insertBefore(rest, line.nextSibling);
  }
  item.remove();
  if (!hasContent(list)) list.remove();
  documentSelection(host.ownerDocument).collapse(line, 0);
}

/** Copies of the inline elements from a caret up to its block, around a line break. */
function emptyLine(from: Node, block: Element): Element {
  let content = block.ownerDocument.createElement("br") as Element;
  for (let node = isElement(from) ? from : from.parentElement!; node !== block; node = node.parentElement!) {
    // Text typed at the edge of a link is outside it.
    if (node.localName === "a") continue;
    const copy = copyOf(node);
    copy.append(content);
    content = copy;
  }
  return content;
}

const innermost = (node: Element): Element => isElement(node.firstChild) && !isLineBreak(node.firstChild) ? innermost(node.firstChild) : node;

/** Move everything after a caret inside `from` to the end of `to`, splitting the elements between. */
function moveRest(point: CaretPoint, from: Element, to: Element): void {
  let [parent, next] = splitText(point);
  let rest: Element | null = null;
  for (;;) {
    const target = parent === from ? to : copyOf(parent as Element);
    if (rest !== null) target.append(rest);
    while (next !== null) {
      const following: Node | null = next.nextSibling;
      target.append(next);
      next = following;
    }
    if (parent === from) return;
    rest = target;
    next = parent.nextSibling;
    parent = parent.parentNode!;
  }
}

/** Whether nothing but a placeholder break follows a caret in its block. */
function endsLine(point: CaretPoint, block: Element): boolean {
  const next = beside(point, block, true);
  return next === null || isLineBreak(next) && beside([next.parentNode!, nodeIndex(next) + 1], block, true) === null;
}

/** The first caret position in a block. */
function startOf(block: Element): CaretPoint {
  const first = beside([block, 0], block, true);
  if (first === null) return [innermost(block), 0];
  if (!isElement(first)) return [first.node, 0];
  return isBlock(first) && !isLineBreak(first) ? startOf(first) : [first.parentNode!, nodeIndex(first)];
}

/** Keep an emptied line open, and show the spaces at its edges. */
function settleLine(block: Element, host: Element, end: boolean): void {
  const edge = beside([block, end ? childrenOf(block).length : 0], block, !end);
  if (edge !== null && !isElement(edge)) settleSpaces(edge.node, edge.offset, host);
  else if (edge === null || isElement(edge) && (isBlock(edge) || end && isLineBreak(edge))) {
    const at = innermost(block);
    if (end) at.append(host.ownerDocument.createElement("br"));
    else block.insertBefore(host.ownerDocument.createElement("br"), block.firstChild);
  }
}

/** Split the block at a collapsed selection in two, and leave the caret in the second. */
export function insertParagraph(host: Element): void {
  const { ownerDocument } = host;
  const selection = documentSelection(ownerDocument);
  const point = onLine([selection.anchorNode!, selection.anchorOffset]);
  const inner = blockOf(point[0], host);
  if (unsplit.has(inner.localName)) return insertLineBreak(host, false);
  const block = splitTarget(inner, host);
  const loose = block === host;
  const opens = beside(point, inner, false) === null;
  const closes = endsLine(point, inner);
  if (!loose && opens && closes && isItem(block) && isList(block.parentElement) && block.parentElement !== host) return leaveList(block, host);

  const right = loose || closes && heading.test(block.localName) ? ownerDocument.createElement("div") : copyOf(block);
  if (opens && (loose || !closes)) {
    const line = loose ? right : copyOf(block);
    line.append(emptyLine(point[0], block));
    if (loose) host.insertBefore(line, host.firstChild);
    else block.parentNode!.insertBefore(line, block);
    if (!closes) {
      if (!loose) selection.collapse(...startOf(block));
      else if (point[0] === host) selection.collapse(host, point[1] + 1);
      return;
    }
    // An empty host gets both lines.
    const second = line.cloneNode(true) as Element;
    host.replaceChildren(line, second);
    return selection.collapse(...startOf(second));
  }
  const place = () => {
    if (loose) host.append(right);
    else block.parentNode!.insertBefore(right, block.nextSibling);
  };
  let caret: CaretPoint | null = null;
  if (closes) {
    right.append(heading.test(block.localName) ? ownerDocument.createElement("br") : emptyLine(point[0], block));
    place();
  } else {
    const within = isText(point[0]) && point[1] !== 0 && point[1] !== point[0].length;
    moveRest(within ? point : outsideInline(outsideInline(point, inner, false), inner, true), block, right);
    settleLine(inner, host, true);
    // Its style there says which spaces need settling.
    place();
    // A space that starts a node stays as it is, as in Chromium, and the caret goes after it.
    const first = beside([right, 0], right, true);
    if (within || first === null || isElement(first) || first.node.data[first.offset] !== " ") {
      settleLine(inner === block ? right : right.firstElementChild!, host, false);
    } else caret = [first.node, first.offset + 1];
  }
  selection.collapse(...caret ?? startOf(right));
}
