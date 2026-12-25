// SPDX-License-Identifier: MIT
// What stands beside a caret, and the spaces around it.

import { childrenOf, Element, implementsNode, Text } from "../document.js";
import type { Node } from "../document.js";
import { atoms, blockOf, computed, isBlock } from "./copy.js";
import { editingState } from "./host.js";
import { nodeIndex } from "../range.js";

export type CaretPoint = [Node, number];

const NBSP = "\u00a0";
const space = /[ \t\n\f\r\u00a0]/;

export const isText = (node: unknown): node is Text => implementsNode(node, Text);
export const isElement = (node: unknown): node is Element => implementsNode(node, Element);
export const isLineBreak = (node: unknown): node is Element => isElement(node) && node.localName === "br";

/** An element a caret passes as one character: replaced content, or an uneditable island. */
export function isAtom(node: unknown): boolean {
  return isElement(node) && (atoms.has(node.localName) || editingState(node) === "false");
}

export function hasContent(node: Node): boolean {
  if (isText(node)) return node.length !== 0;
  if (!isElement(node)) return false;
  return isAtom(node) || childrenOf(node).some(hasContent);
}

/**
 * What a caret meets first in its container, skipping empty nodes: the index
 * of a character in a Text node, an atom or a block, or null at the edge.
 */
export function beside([node, offset]: CaretPoint, container: Node, forward: boolean): { node: Text; offset: number } | Element | null {
  if (isText(node) && (forward ? offset < node.length : offset > 0)) return { node, offset: forward ? offset : offset - 1 };
  let current: Node = node;
  let next: Node | null = isText(node) ? null : childrenOf(node)[forward ? offset : offset - 1] ?? null;
  for (;;) {
    while (next === null) {
      if (current === container) return null;
      next = forward ? current.nextSibling : current.previousSibling;
      if (next === null) current = current.parentNode!;
    }
    if (isText(next)) {
      if (next.length !== 0) return { node: next, offset: forward ? 0 : next.length - 1 };
    } else if (isElement(next) && (isAtom(next) || isBlock(next))) return next;
    current = next;
    next = childrenOf(current)[forward ? 0 : childrenOf(current).length - 1] ?? null;
  }
}

/** Where a caret at the start of a node goes in Chromium: after what stands before it on the line. */
export function canonicalCaret(point: CaretPoint, container: Node): CaretPoint {
  if (!isText(point[0]) || point[1] !== 0) return point;
  const before = beside(point, container, false);
  if (before === null) return point;
  if (!isElement(before)) {
    const broken = before.node.data[before.offset] === "\n" && preservesSpaces(before.node);
    return broken ? point : [before.node, before.offset + 1];
  }
  return !isAtom(before) || before.localName === "br" || isBlock(before) || before.hasAttribute("contenteditable") ? point :
    [before.parentNode!, nodeIndex(before) + 1];
}

/** Whether nothing but a placeholder break follows a caret in its block. */
export function endsLine(point: CaretPoint, block: Element): boolean {
  const next = beside(point, block, true);
  return next === null || isLineBreak(next) && beside([next.parentNode!, nodeIndex(next) + 1], block, true) === null;
}

/** The character beside a caret on its line, or null at the line's edge. */
export function adjacent(point: CaretPoint, container: Node, forward: boolean): string | null {
  const next = beside(point, container, forward);
  if (next === null) return null;
  if (!isElement(next)) return next.node.data[next.offset];
  return isLineBreak(next) || isBlock(next) ? null : "x";
}

/** Whether white space in a node shows as it is written. */
export function preservesSpaces(node: Node): boolean {
  const element = isElement(node) ? node : node.parentElement!;
  return /^(pre|break-spaces|preserve)/.test(computed(element, "white-space"));
}

/** Spaces that collapsing would lose become non-breaking, as in Chromium. */
export function visibleSpaces(text: string, before: string | null, after: string | null): string {
  return text.replace(/ +/g, (run: string, start: number) => {
    const chars = Array.from(run, (_, index) => run.length > 1 && index % 2 === 0 ? NBSP : " ");
    const end = start + run.length === text.length;
    if (start === 0 && (before === null || before === " ")) chars[0] = NBSP;
    if (end && (after === null || after === " ")) chars[chars.length - 1] = NBSP;
    return chars.join("");
  });
}

/** Settle the run of spaces at an offset, whose neighbours an edit changed. */
export function settleSpaces(text: Text, offset: number, host: Element): void {
  const { data } = text;
  let start = offset;
  let end = offset;
  while (start > 0 && space.test(data[start - 1])) start--;
  while (end < data.length && space.test(data[end])) end++;
  if (start === end || preservesSpaces(text)) return;
  const before = start > 0 ? data[start - 1] : adjacent([text, 0], blockOf(text, host), false);
  const run = visibleSpaces(" ".repeat(end - start), before, data[end] ?? null);
  if (run !== data.slice(start, end)) text.replaceData(start, end - start, run);
}

/**
 * Drop the spaces beside a caret that collapsing hides, which an insertion
 * there would otherwise bring out. Returns where the caret moves to.
 */
export function dropHiddenSpaces(text: Text, offset: number, host: Element): number {
  const { data } = text;
  const collapsible = /[ \t\n\f\r]/;
  let start = offset;
  let end = offset;
  while (start > 0 && collapsible.test(data[start - 1])) start--;
  while (end < data.length && collapsible.test(data[end])) end++;
  if (start === end || preservesSpaces(text)) return offset;
  const container = blockOf(text, host);
  const before = adjacent([text, start], container, false);
  const shown = before !== null && !collapsible.test(before) && adjacent([text, end], container, true) !== null ? 1 : 0;
  if (end - start <= shown) return offset;
  text.replaceData(start, end - start, " ".repeat(shown));
  return offset === start ? start : start + shown;
}
