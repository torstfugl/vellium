// SPDX-License-Identifier: MIT
// Deletion in an editing host: what a key takes, and how the rest closes up.

import { childrenOf } from "../document.js";
import type { Element, Node } from "../document.js";
import { newRange, nodeIndex } from "../range.js";
import type { Range } from "../range.js";
import { documentSelection } from "../selection.js";
import { backspaceStart, clusterEnd } from "./characters.js";
import { blockOf, isBlock } from "./copy.js";
import { measureMove } from "./movement.js";
import { adjacent, beside, hasContent, isElement, isLineBreak, isText, preservesSpaces } from "./text.js";
import type { CaretPoint } from "./text.js";

export type DeletionUnit = "character" | "word" | "lineboundary";

/** Whether a caret has nothing before it, or after it, on its line. */
export function atLineEdge(point: CaretPoint, container: Element, forward: boolean): boolean {
  const next = adjacent(point, container, forward);
  return next === null || next === "\n" && preservesSpaces(point[0]);
}

/** The line break that keeps a caret's line open where no text does, which typing replaces. */
export function placeholderAt(point: CaretPoint, container: Element): Element | null {
  const next = beside(point, container, true);
  if (!isLineBreak(next) || !endsBlock(next, container)) return null;
  return isElement(beside(point, container, false)) || atLineEdge(point, container, false) ? next : null;
}

function endsBlock(lineBreak: Element, container: Element): boolean {
  const next = beside([lineBreak.parentNode!, nodeIndex(lineBreak) + 1], container, true);
  return next === null || isElement(next) && isBlock(next);
}

/** An atom's own range, between the texts on either side of it. */
function aroundAtom(atom: Element): [CaretPoint, CaretPoint] {
  const parent = atom.parentNode!;
  const index = nodeIndex(atom);
  const { previousSibling, nextSibling } = atom;
  if (atom.getAttribute("contenteditable") === null) return [[parent, index], [parent, index + 1]];
  return [isText(previousSibling) ? [previousSibling, previousSibling.length] : [parent, index],
    isText(nextSibling) ? [nextSibling, 0] : [parent, index + 1]];
}

/** Extend the caret over the rendered text, or null where nothing is laid out. */
function measured(host: Element, caret: CaretPoint, unit: DeletionUnit, forward: boolean): CaretPoint | null {
  const at = { node: caret[0], offset: caret[1], upstream: false };
  let focus;
  try {
    focus = measureMove(host.ownerDocument, at, at, host, "extend", forward ? "forward" : "backward", unit, null)?.focus;
  } catch {
    return null;
  }
  if (focus === undefined || focus.node === caret[0] && focus.offset === caret[1]) return null;
  const last = isText(focus.node) ? null : childrenOf(focus.node)[focus.offset - 1];
  // An empty block's line is before the break that holds it open.
  return [focus.node, isLineBreak(last) && endsBlock(last, blockOf(last, host)) ? focus.offset - 1 : focus.offset];
}

/** What deleting one unit from a caret removes; collapsed where there is nothing. */
export function deletionRange(host: Element, caret: CaretPoint, unit: DeletionUnit, forward: boolean): Range {
  const document = host.ownerDocument;
  const ordered = (to: CaretPoint, from = caret): Range =>
    forward ? newRange(document, ...from, ...to) : newRange(document, ...to, ...from);
  const container = blockOf(caret[0], host);
  if (unit === "character") {
    const next = beside(caret, container, forward);
    if (isElement(next)) {
      if (!isBlock(next) && !(forward && isLineBreak(next) && endsBlock(next, container))) {
        return newRange(document, ...aroundAtom(next)[0], ...aroundAtom(next)[1]);
      }
    } else if (next !== null) {
      const { node, offset } = next;
      const { data } = node;
      // Only layout knows how much of a run of collapsible spaces one press takes.
      const collapses = /[ \t\n\f\r]/.test(data[offset]) && !preservesSpaces(node);
      if (!collapses) {
        return forward ? newRange(document, node, offset, node, clusterEnd(data, offset)) :
          newRange(document, node, backspaceStart(data, offset + 1), node, offset + 1);
      }
      const to = measured(host, caret, unit, forward);
      return ordered(to ?? [node, forward ? offset + 1 : offset]);
    }
  }
  // A break that only holds the line open is not a stop of its own.
  const held = forward ? beside(caret, container, true) : null;
  const from: CaretPoint = isLineBreak(held) && endsBlock(held, container) ? [held.parentNode!, nodeIndex(held) + 1] : caret;
  const to = measured(host, from, unit, forward);
  if (to === null) return unit === "lineboundary" ? deletionRange(host, caret, "character", forward) : ordered(caret);
  const other = blockOf(to[0], host);
  if (other === container) return ordered(to);
  // Across a block's edge the range ends where the later block starts.
  return forward ? ordered([other, 0]) : ordered(to, [container, 0]);
}

/** Spaces that the deletion brought together or to a line's edge stay visible. */
function keepSpaces(point: CaretPoint, block: Element): void {
  if (preservesSpaces(point[0])) return;
  const text = (forward: boolean) => {
    const next = beside(point, block, forward);
    return isElement(next) ? null : next;
  };
  const before = text(false);
  const after = text(true);
  const space = (at: typeof before) => at !== null && at.node.data[at.offset] === " ";
  const keep = (at: NonNullable<typeof before>) => at.node.replaceData(at.offset, 1, " ");
  if (space(before) && space(after)) keep(before!.node === after!.node ? before! : after!);
  else if (space(before) && after === null) keep(before!);
  else if (space(after) && before === null) keep(after!);
}

/**
 * Remove the selected content as a cut does in an editing host. An insertion
 * to follow settles the spaces at the gap itself.
 */
export function deleteSelection(range: Range, host: Element, settleSpaces = true): void {
  const { startContainer, startOffset, endContainer } = range;
  const startBlock = blockOf(startContainer, host);
  const endBlock = blockOf(endContainer, host);
  const deletion = range.cloneRange();
  deletion.deleteContents();
  let [node, offset]: CaretPoint = host.contains(startContainer) ? [startContainer, startOffset] :
    [deletion.startContainer, deletion.startOffset];
  let emptied: Node = endContainer;
  while (emptied !== host && host.contains(emptied) && !hasContent(emptied) && !emptied.contains(node) && !(isElement(emptied) && isBlock(emptied))) {
    const parent: Node = emptied.parentNode!;
    parent.removeChild(emptied);
    emptied = parent;
  }

  // The rest of the last block joins the first one.
  const joins = startBlock !== endBlock && host.contains(endBlock) && host.contains(startBlock) && !endBlock.contains(startBlock);
  if (joins) {
    for (const block of [startBlock, endBlock]) {
      // A break that kept an empty block open has no line left to hold.
      const only = beside([block, 0], block, true);
      if (isLineBreak(only) && endsBlock(only, block)) only.remove();
    }
    if (node === startBlock) offset = Math.min(offset, childrenOf(startBlock).length);
    let parent = endBlock.parentElement!;
    if (startBlock.contains(endBlock)) {
      let outer: Element = endBlock;
      while (outer.parentElement !== startBlock) outer = outer.parentElement!;
      while (endBlock.firstChild) startBlock.insertBefore(endBlock.firstChild, outer);
    } else {
      while (endBlock.firstChild) startBlock.append(endBlock.firstChild);
    }
    endBlock.remove();
    while (parent !== host && !parent.contains(startBlock) && !hasContent(parent)) {
      const above: Element = parent.parentElement!;
      parent.remove();
      parent = above;
    }
  }

  // Drop the text and inline formatting the deletion emptied.
  while (node !== host && !hasContent(node) && !(isElement(node) && isBlock(node))) {
    const parent: Node = node.parentNode!;
    const index = nodeIndex(node);
    parent.removeChild(node);
    [node, offset] = [parent, index];
  }
  if (!isText(node)) {
    const container = blockOf(node, host);
    const previous = beside([node, offset], container, false);
    const next = beside([node, offset], container, true);
    if (previous !== null && !isElement(previous)) [node, offset] = [previous.node, previous.offset + 1];
    else if (next !== null && !isElement(next)) [node, offset] = [next.node, next.offset];
  }

  // Text that a join brought together becomes one node.
  if (joins && isText(node) && isText(node.nextSibling)) {
    node.appendData(node.nextSibling.data);
    node.nextSibling.remove();
  }

  const block = blockOf(node, host);
  if (!hasContent(block)) {
    block.append(block.ownerDocument.createElement("br"));
    [node, offset] = [block, 0];
  } else if (settleSpaces) {
    keepSpaces([node, offset], block);
    [node, offset] = keepLine([node, offset], block);
  }
  documentSelection(host.ownerDocument).collapse(node, offset);
}

/** A line the deletion emptied stays open with a line break of its own. */
function keepLine(point: CaretPoint, block: Element): CaretPoint {
  const next = beside(point, block, true);
  if (next !== null && !(isElement(next) && isBlock(next)) || !atLineEdge(point, block, false)) return point;
  const [node, offset] = point;
  const parent: Node = isText(node) ? node.parentNode! : node;
  const index = isText(node) ? nodeIndex(node) + (offset === 0 ? 0 : 1) : offset;
  parent.insertBefore(block.ownerDocument.createElement("br"), childrenOf(parent)[index] ?? null);
  return [parent, index];
}
