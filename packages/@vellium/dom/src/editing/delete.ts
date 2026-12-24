// SPDX-License-Identifier: MIT
// Deletion in an editing host: what a key takes, and how the rest closes up.

import { childrenOf } from "../document.js";
import type { Element, Node, Text } from "../document.js";
import { newRange, nodeIndex } from "../range.js";
import type { Range } from "../range.js";
import { documentSelection } from "../selection.js";
import { backspaceStart, clusterEnd } from "./characters.js";
import { blockOf, isBlock } from "./copy.js";
import { measureMove } from "./movement.js";
import { adjacent, beside, canonicalCaret, hasContent, isAtom, isElement, isLineBreak, isText, preservesSpaces } from "./text.js";
import type { CaretPoint } from "./text.js";

export type DeletionUnit = "character" | "word" | "lineboundary";

const formatting = new Set("b strong i em u s strike del ins sub sup".split(" "));
const typingStyles = new WeakMap<Element, { styles: Element[]; node: Node | null; offset: number }>();

/** Give text typed at the caret this formatting, innermost first, until the selection moves. */
export function keepTypingStyle(host: Element, styles: Element[]): void {
  const { anchorNode: node, anchorOffset: offset } = documentSelection(host.ownerDocument);
  if (styles.length === 0) typingStyles.delete(host);
  else typingStyles.set(host, { styles, node, offset });
}

/** The formatting to give text typed at the caret. */
export function typingStyle(host: Element): Element[] {
  const kept = typingStyles.get(host);
  const { anchorNode, anchorOffset, isCollapsed } = documentSelection(host.ownerDocument);
  return kept !== undefined && isCollapsed && kept.node === anchorNode && kept.offset === anchorOffset ? kept.styles : [];
}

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

/** The caret beside the content it deletes, which can be in another node. */
function besideContent(caret: CaretPoint, container: Element, forward: boolean): CaretPoint {
  const next = beside(caret, container, forward);
  if (next === null) return caret;
  if (!isElement(next)) return [next.node, forward ? next.offset : next.offset + 1];
  return isBlock(next) || isLineBreak(next) ? caret : aroundAtom(next)[forward ? 0 : 1];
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
      return ordered(to ?? [node, forward ? offset + 1 : offset], besideContent(caret, container, forward));
    }
  }
  // A break that only holds the line open is not a stop of its own.
  const held = forward ? beside(caret, container, true) : null;
  const from: CaretPoint = isLineBreak(held) && endsBlock(held, container) ? [held.parentNode!, nodeIndex(held) + 1] : caret;
  const to = measured(host, from, unit, forward);
  if (to === null) return unit === "lineboundary" ? deletionRange(host, caret, "character", forward) : ordered(caret);
  const table = tableEdge(caret[0], to, host, forward);
  if (table !== null) return ordered(table, forward ? from : [container, 0]);
  if (ruleBeside(to, forward) !== null) return ordered(to, forward ? caret : [container, 0]);
  const other = blockOf(to[0], host);
  if (other === container) return ordered(to, from === caret ? besideContent(caret, container, forward) : from);
  // Across a block's edge the range ends where the later block starts.
  return forward ? ordered([other, 0]) : ordered(to, [container, 0]);
}

const cellOf = (node: Node, host: Element): Element | null => {
  for (let at: Node | null = node; at !== null && at !== host; at = at.parentNode) if (isElement(at) && /^t[dh]$/.test(at.localName)) return at;
  return null;
};

function outerTable(cell: Element, host: Element, besides: Node): Element {
  let table = cell;
  for (let at: Element = cell; at !== host && !at.contains(besides); at = at.parentElement!) if (at.localName === "table") table = at;
  return table;
}

/** The side of a table that a deletion meets when it goes into it or out of it. */
function tableEdge(from: Node, to: CaretPoint, host: Element, forward: boolean): CaretPoint | null {
  const [own, other] = [cellOf(from, host), cellOf(to[0], host)];
  if (own === other || own !== null && other !== null) return null;
  const table = outerTable((own ?? other)!, host, own === null ? from : to[0]);
  if (own === null) return forward ? [table, 0] : [table, childrenOf(table).length];
  return forward ? [table, childrenOf(table).length] : [table, 0];
}

/** The horizontal rule on the far side of a point. */
function ruleBeside([node, offset]: CaretPoint, forward: boolean): Element | null {
  const child = isText(node) ? undefined : childrenOf(node)[forward ? offset : offset - 1];
  return isElement(child) && child.localName === "hr" ? child : null;
}

/**
 * Deleting from a caret past the edge of its block, where the blocks do not
 * join: a rule goes and a table stays. Null for any other deletion.
 */
export function deleteBeside(range: Range, host: Element, forward: boolean): boolean | null {
  const { startContainer, startOffset, endContainer, endOffset } = range;
  const [near, far]: [CaretPoint, CaretPoint] = forward ? [[startContainer, startOffset], [endContainer, endOffset]] :
    [[endContainer, endOffset], [startContainer, startOffset]];
  const rule = ruleBeside(far, forward);
  if (rule !== null && blockOf(near[0], host) !== rule.parentNode) {
    rule.remove();
    return true;
  }
  if (cellOf(near[0], host) !== null && cellOf(near[0], host) !== cellOf(far[0], host)) return false;
  const [table] = far;
  if (!isElement(table) || table.localName !== "table" || table.contains(near[0])) return null;
  const selection = documentSelection(host.ownerDocument);
  if (forward) {
    // The first press selects the table, and the next one deletes it.
    selection.setBaseAndExtent(...near, table.parentNode!, nodeIndex(table) + 1);
    return true;
  }
  // Text after a table leaves its block, since it cannot join a cell.
  const block = blockOf(near[0], host);
  if (block === host || !hasContent(block)) {
    if (block !== host) block.remove();
    return block !== host;
  }
  const first = block.firstChild!;
  while (block.firstChild) block.before(block.firstChild);
  block.remove();
  if (isText(first)) selection.collapse(first, 0);
  else selection.collapse(first.parentNode!, nodeIndex(first));
  return true;
}

/** Delete a range that ends in a table cell it does not start in. Rows it covers go, and other cells are emptied. */
function deleteAcrossCells(range: Range, host: Element, startCell: Element | null, endCell: Element): void {
  const { commonAncestorContainer: common } = range;
  const within = (tag: string) => [...(common as Element).getElementsByTagName(tag)].filter(element => range.intersectsNode(element) &&
    !element.contains(range.startContainer) && !element.contains(range.endContainer));
  const [rows, cells] = [within("tr"), [...within("td"), ...within("th")]];
  const start = range.cloneRange();
  const end = range.cloneRange();
  if (startCell !== null) start.setEnd(startCell, childrenOf(startCell).length);
  else start.setEndBefore(outerTable(endCell, host, range.startContainer));
  end.setStart(endCell, 0);
  end.deleteContents();
  start.deleteContents();
  for (const row of rows) row.remove();
  for (const cell of cells) cell.replaceChildren();
}

/** Whether a range holds all the text of a table, from its first cell to its last. */
function wholeTable(range: Range, startCell: Element, endCell: Element): Element | null {
  let table: Element | null = startCell;
  while (table !== null && table.localName !== "table") table = table.parentElement;
  if (table === null || !table.contains(endCell)) return null;
  const cells = [...table.getElementsByTagName("*")].filter(element => /^t[dh]$/.test(element.localName));
  return cells[0] === startCell && cells.at(-1) === endCell &&
    beside([range.startContainer, range.startOffset], startCell, false) === null &&
    beside([range.endContainer, range.endOffset], endCell, true) === null ? table : null;
}

/** Move the first line of a block, up to its first break or block, in front of a node of another. */
function moveLine(from: Element, to: Element, before: Node | null): void {
  while (from.firstChild !== null && from.firstChild !== before) {
    const node: Node = from.firstChild;
    if (isElement(node) && isBlock(node) && !isAtom(node)) return;
    if (isLineBreak(node)) return void node.remove();
    const breaks = isText(node) && preservesSpaces(node) ? node.data.indexOf("\n") : -1;
    if (breaks !== -1) {
      const text = node as Text;
      const line = text.data.slice(0, breaks);
      text.deleteData(0, breaks + 1);
      if (text.length === 0) text.remove();
      if (line !== "") to.insertBefore(to.ownerDocument.createTextNode(line), before);
      return;
    }
    to.insertBefore(node, before);
  }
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
  else if (space(after) && after!.offset === 0 && before !== null && before.node !== after!.node) keep(after!);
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
  const startCell = cellOf(startContainer, host);
  const endCell = cellOf(endContainer, host);
  const across = endCell !== null && endCell !== startCell && !endCell.contains(startContainer);
  const table = across && startCell !== null && settleSpaces ? wholeTable(range, startCell, endCell) : null;
  if (table !== null) {
    const lineBreak = host.ownerDocument.createElement("br");
    table.replaceWith(lineBreak);
    documentSelection(host.ownerDocument).collapse(lineBreak.parentNode, nodeIndex(lineBreak));
    return;
  }
  const deletion = range.cloneRange();
  if (across) deleteAcrossCells(range, host, startCell, endCell);
  else deletion.deleteContents();
  let [node, offset]: CaretPoint = host.contains(startContainer) ? [startContainer, startOffset] :
    [deletion.startContainer, deletion.startOffset];
  let emptied: Node = endContainer;
  while (!across && emptied !== host && host.contains(emptied) && !hasContent(emptied) && !emptied.contains(node) && !(isElement(emptied) && isBlock(emptied))) {
    const parent: Node = emptied.parentNode!;
    parent.removeChild(emptied);
    emptied = parent;
  }

  // The rest of the last block joins the first one.
  const joins = !across && startBlock !== endBlock && host.contains(endBlock) && host.contains(startBlock) && !endBlock.contains(startBlock);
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
      moveLine(endBlock, startBlock, outer);
    } else moveLine(endBlock, startBlock, null);
    if (!hasContent(endBlock)) endBlock.remove();
    while (!endBlock.isConnected && parent !== host && !parent.contains(startBlock) && !hasContent(parent)) {
      const above: Element = parent.parentElement!;
      parent.remove();
      parent = above;
    }
  }

  // Drop the text and inline formatting the deletion emptied. Text typed next has the formatting again.
  const styles: Element[] = [];
  while (node !== host && !hasContent(node) && !(isElement(node) && isBlock(node))) {
    const parent: Node = node.parentNode!;
    const index = nodeIndex(node);
    parent.removeChild(node);
    if (isElement(node) && formatting.has(node.localName)) styles.push(node.cloneNode(false) as Element);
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
    [node, offset] = canonicalCaret(keepLine([node, offset], block), block);
  }
  documentSelection(host.ownerDocument).collapse(node, offset);
  keepTypingStyle(host, styles);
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
