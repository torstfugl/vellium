// SPDX-License-Identifier: MIT
// Keys that scroll: arrows, Space, Page Up and Down, Home and End. In an
// editing host, Page Up and Down take the caret along.

import { implementsNode, spaceActivates, HTMLInputElement, HTMLSelectElement, HTMLTextAreaElement } from "./document.js";
import type { Document, Element, Node } from "./document.js";
import { computed } from "./editing/copy.js";
import { caretAt } from "./editing/drop.js";
import { editingHostFor } from "./editing/host.js";
import { measureMove } from "./editing/movement.js";
import type { Point } from "./editing/movement.js";
import { isText } from "./editing/text.js";
import type { KeyboardEvent } from "./events.js";
import { newRange } from "./range.js";
import type { Range } from "./range.js";
import { isListBox } from "./select-list.js";
import { applyDocumentSelection, documentSelection } from "./selection.js";

// Chromium's steps: 40px for an arrow, and the part of a page that a page key moves.
const LINE = 40;
const PAGE = 0.875;

type Box = { left: number; top: number; bottom: number; height: number };
type Boxed = { getBoundingClientRect(): Box };
type Scroller = Element & Boxed & {
  scrollTop: number; scrollLeft: number; scrollHeight: number; scrollWidth: number; clientHeight: number; clientWidth: number;
};
type Axis = "x" | "y";

function room(element: Scroller, axis: Axis, forward: boolean): boolean {
  const [at, size, port] = axis === "y" ? [element.scrollTop, element.scrollHeight, element.clientHeight] :
    [element.scrollLeft, element.scrollWidth, element.clientWidth];
  return size > port && (forward ? at < size - port - 1 : Math.abs(at) > 0);
}

/** The nearest ancestor that can still scroll that way, or else the page. */
function scrollerFor(from: Element, axis: Axis, forward: boolean): Scroller | null {
  const page = from.ownerDocument.scrollingElement as Scroller | null;
  for (let element: Element | null = from; element !== null && element !== page; element = element.parentElement) {
    if (/^(auto|scroll)$/.test(computed(element, `overflow-${axis}`)) && room(element as Scroller, axis, forward)) return element as Scroller;
  }
  return page !== null && !/^(hidden|clip)$/.test(computed(page, `overflow-${axis}`)) && room(page, axis, forward) ? page : null;
}

function caretBox(document: Document, node: Node, offset: number): Box {
  // The caret beside a child shows at the edge of what the child holds.
  for (let children = node.childNodes; node.nodeType === 1 && children.length > 0; children = node.childNodes) {
    const end = offset >= children.length;
    node = children[end ? children.length - 1 : offset];
    offset = end ? (isText(node) ? node.length : node.childNodes.length) : 0;
  }
  const range = newRange(document, node, offset, node, offset);
  const box = (range as Range & Boxed).getBoundingClientRect();
  if (box.height > 0) return box;
  const { startContainer } = range;
  const element = startContainer.nodeType === 1 ? startContainer as Element : startContainer.parentElement!;
  return (element as Element & Boxed).getBoundingClientRect();
}

/** Move the caret by a page and scroll so that it keeps its place on screen. */
function movePage(host: Element, forward: boolean, extend: boolean): boolean {
  const document = host.ownerDocument;
  const selection = documentSelection(document);
  const { anchorNode, anchorOffset } = selection;
  if (anchorNode === null || selection.focusNode === null) return false;
  // Without Shift, the end of a selection that the key points to moves.
  const range = selection.getRangeAt(0);
  const [focusNode, focusOffset] = extend ? [selection.focusNode, selection.focusOffset] :
    forward ? [range.endContainer, range.endOffset] : [range.startContainer, range.startOffset];
  const before = caretBox(document, focusNode, focusOffset);
  const scroller = scrollerFor(host, "y", forward);
  const view = document.defaultView as { innerHeight?: number } | null;
  const height = Math.min((host as Scroller).clientHeight, view?.innerHeight ?? Infinity);
  const page = (forward ? 1 : -1) * height * PAGE;
  const from = scroller?.scrollTop ?? 0;
  if (scroller !== null) scroller.scrollTop = from + page;
  const moved = scroller === null ? 0 : scroller.scrollTop - from;
  // A page is whole lines that fit in it, so measure from the line's far edge.
  const line = parseFloat(computed(focusNode.nodeType === 1 ? focusNode as Element : focusNode.parentElement!, "line-height")) || before.height;
  const middle = before.top + before.height / 2;
  const edge = forward ? middle - line / 2 + 1 : middle + line / 2 - 1;
  const edges = (host as Element & Boxed).getBoundingClientRect();
  // Text that runs out of a host that does not clip it is in reach too.
  const bottom = scroller === host ? edges.bottom : Math.max(edges.bottom, edges.top + (host as Scroller).scrollHeight);
  const y = Math.min(Math.max(edge + page - moved, edges.top + 1), bottom - 1);
  const found = caretAt(document, before.left, y);
  if (found === null || !host.contains(found.startContainer)) return moved !== 0;
  let focus: Point = { node: found.startContainer, offset: found.startOffset, upstream: false };
  // Between two lines, the page ends on the nearer one to the caret.
  const reached = caretBox(document, focus.node, focus.offset);
  if (forward ? reached.top > y : reached.bottom < y) {
    focus = measureMove(document, focus, focus, host, "move", forward ? "backward" : "forward", "line", before.left)?.focus ?? focus;
  }
  // A page that ends on the last line goes to its end, and to the start on the first.
  const end = (granularity: string) => measureMove(document, focus, focus, host, "move", forward ? "forward" : "backward", granularity, null)?.focus;
  const last = end("documentboundary");
  const own = end("lineboundary");
  if (last !== undefined && last.node === own?.node && last.offset === own.offset) focus = last;
  const after = caretBox(document, focus.node, focus.offset);
  if (!extend && !range.collapsed && after.left === before.left && after.top === before.top) return moved !== 0;
  applyDocumentSelection(document, extend ? { node: anchorNode, offset: anchorOffset, upstream: false } : focus, focus, null);
  if (scroller !== null) scroller.scrollTop += after.top - before.top;
  return true;
}

/**
 * Scroll for a key that did nothing else. `pressed` is where the last press
 * landed, which the keys act on while nothing has the focus.
 */
export function scrollByKey(target: Element, pressed: Element | null, event: KeyboardEvent): boolean {
  const { key, shiftKey, ctrlKey, altKey, metaKey } = event;
  if (event.type !== "keydown" || event.isComposing || altKey || metaKey) return false;
  const paging = key === "PageUp" || key === "PageDown";
  if (ctrlKey && key !== "Home" && key !== "End") return false;
  const host = editingHostFor(target);
  if (host !== null) return paging && movePage(host, key === "PageDown", shiftKey);
  if (implementsNode(target, HTMLTextAreaElement) || implementsNode(target, HTMLSelectElement) && !isListBox(target) || implementsNode(target, HTMLInputElement) && !paging ||
      key === " " && spaceActivates(target)) return false;
  const idle = target === target.ownerDocument.body || target === target.ownerDocument.documentElement;
  const from = idle && pressed?.isConnected ? pressed : target;
  const forward = key === " " ? !shiftKey : ["ArrowDown", "ArrowRight", "PageDown", "End"].includes(key);
  const axis = key === "ArrowLeft" || key === "ArrowRight" ? "x" : "y";
  if (key !== " " && !paging && !["ArrowUp", "ArrowDown", "ArrowLeft", "ArrowRight", "Home", "End"].includes(key)) return false;
  const scroller = scrollerFor(from, axis, forward);
  if (scroller === null) return false;
  const sign = forward ? 1 : -1;
  if (axis === "x") scroller.scrollLeft += sign * LINE;
  else if (key === "Home" || key === "End") scroller.scrollTop = forward ? scroller.scrollHeight : 0;
  else scroller.scrollTop += sign * (key.startsWith("Arrow") ? LINE : scroller.clientHeight * PAGE);
  return true;
}
