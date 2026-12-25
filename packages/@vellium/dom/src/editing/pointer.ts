// SPDX-License-Identifier: MIT
import { connectedInputTarget, Element, finishComposition, focusedElement, focusFromPointer, implementsNode, nativeRead, nodeId } from "../document.js";
import type { Document, Node } from "../document.js";
import { dispatchTrustedEvent, Event } from "../events.js";
import { comparePoints, nodeIndex, nodeLength, nodeRoot } from "../range.js";
import { applyDocumentSelection, documentSelection, documentSelectionAnchor, scopedPoint, selectionPress } from "../selection.js";
import { computed } from "./copy.js";
import { editingHostFor, isEditable } from "./host.js";
import { revealMove } from "./movement.js";
import type { Point } from "./movement.js";

type Unit = { start: Point; end: Point };
export type DocumentPress = { target: Element; host: Element | null; clickCount: number; directionless: boolean; base: Unit };

function hitUnit(target: Element, x: number, y: number, clickCount: number, anchor: Point | null, spaces = false): Unit | null {
  if (!target.isConnected) return null;
  let result: unknown;
  try {
    result = nativeRead(target, 20, { x, y, clickCount, spaces, anchor: anchor ? nodeId(anchor.node) : 0, anchorOffset: anchor?.offset ?? 0 });
  } catch {
    // A retired document or a DOM without layout has no selectable hit.
    return null;
  }
  if (!Array.isArray(result) || result.length !== 2) return null;
  const point = (value: unknown): Point | null => {
    if (!Array.isArray(value)) return null;
    const [id, offset, upstream] = value;
    const node = connectedInputTarget(target.ownerDocument, id);
    return node && Number.isInteger(offset) && offset >= 0 && offset <= nodeLength(node) ? { node, offset, upstream } : null;
  };
  const start = point(result[0]), end = point(result[1]);
  return start && end ? { start, end } : null;
}

/**
 * A drag from inside an editing host hit tests the host itself once the
 * pointer leaves it, as Chromium does, so the platform decides which position
 * a point beside, above or below it means.
 */
function hitFrom(host: Element | null, hit: Element, x: number, y: number, clickCount: number, anchor: Point): Unit | null {
  return hitUnit(host === null || host.contains(hit) ? hit : host, x, y, clickCount, anchor);
}

const atoms = new Set(["br", "canvas", "hr", "iframe", "img", "input", "select", "textarea", "video"]);

/** Whether editing starts or stops at this node. */
function isBoundary(node: Node | undefined): boolean {
  return implementsNode(node, Element) && isEditable(node) !== isEditable(node.parentElement);
}

/** The editing host or non-editable island the node belongs to; null for the rest of the page. */
function editingContext(node: Node | null): Element | null {
  let element = node === null || implementsNode(node, Element) ? node : node.parentElement;
  while (element !== null && !isBoundary(element)) element = element.parentElement;
  return element;
}

const rendered = (node: Node): boolean => implementsNode(node, Element) || node.nodeType === 3 && /[^\t\n\f\r ]/.test(node.nodeValue!);

/** The caret position at the start or end of a node's content. */
export function edge(node: Node, first: boolean): Point {
  for (;;) {
    if (implementsNode(node, Element) && atoms.has(node.localName)) {
      return { node: node.parentNode!, offset: nodeIndex(node) + (first ? 0 : 1), upstream: !first };
    }
    const children: Node[] = Array.from(node.childNodes);
    const child: Node | undefined = (first ? children : children.reverse()).find(rendered);
    if (child === undefined) return { node, offset: first ? 0 : nodeLength(node), upstream: !first };
    node = child;
  }
}

/** A position beside an editing boundary moves to the text on its own side; null when there is none. */
function besideBoundary(point: Point, deep = false): Point | null {
  if (!implementsNode(point.node, Element)) return point;
  const children = Array.from(point.node.childNodes);
  const before = isBoundary(children[point.offset]);
  const after = isBoundary(children[point.offset - 1]);
  if (!before && !after) return point;
  if (before && after) return null;
  const sibling = before ? children.slice(0, point.offset).reverse().find(rendered) : children.slice(point.offset).find(rendered);
  if (sibling === undefined || isBoundary(sibling)) return null;
  // Chromium extends to a following element's own first position, but a press goes into it.
  return !deep && after && implementsNode(sibling, Element) && !atoms.has(sibling.localName) ?
    { node: sibling, offset: 0, upstream: false } : edge(sibling, !before);
}

/**
 * Keep a selection's focus in the editing context of its anchor, as Chromium
 * does: it stops at the edge of the anchor's host, and stops short of the
 * content of a host or island it reaches into.
 */
function withinBoundaries(base: Point, focus: Point, backward: boolean): Point {
  const own = editingContext(base.node);
  let other = editingContext(focus.node);
  if (own === other) return besideBoundary(focus) ?? focus;
  if (own !== null && !own.contains(focus.node)) return edge(own, backward);
  for (let outer = editingContext(other!.parentElement); outer !== own; outer = editingContext(other!.parentElement)) other = outer;
  return { node: other!, offset: backward ? other!.childNodes.length : 0, upstream: backward };
}

/**
 * Chromium focuses the host a selection was started in, or else the one it
 * starts in, as when a drag from after a host runs back into it.
 */
function focusSelectionHost(base: Point, focus: Point, backward: boolean, time: number): void {
  const host = editingHostFor(base.node) ?? editingHostFor((backward ? focus : base).node);
  if (host === null) return;
  const active = focusedElement(host.ownerDocument);
  if (active === null || !host.contains(active)) focusFromPointer(host.ownerDocument, host, time);
}

function extendPress(press: DocumentPress, unit: Unit, time: number): void {
  const { start, end } = press.base;
  const backward = comparePoints(unit.start.node, unit.start.offset, start.node, start.offset) < 0;
  const base = backward ? end : start;
  const focus = withinBoundaries(base, backward ? unit.start : unit.end, backward);
  const repeated = press.clickCount > 1 ? { base: press.base, clickCount: press.clickCount } : undefined;
  applyDocumentSelection(press.target.ownerDocument, base, focus, null, press.directionless, repeated);
  focusSelectionHost(base, focus, backward, time);
  if (press.host && base.node === focus.node && base.offset === focus.offset) revealMove(press.host, focus);
}

export function beginDocumentPress(document: Document, target: Element, x: number, y: number,
  clickCount: number, shift: boolean, os: string | undefined, time: number): DocumentPress | null {
  // Chromium on macOS lets a press with Shift take either end.
  const directionless = os === "macos";
  finishComposition(document, time);
  const last = shift ? documentSelectionAnchor(document) : null;
  const anchor = last !== null && nodeRoot(last.node) === nodeRoot(target) ? last : null;
  const first = hitUnit(target, x, y, 1, anchor);
  if (!first || !dispatchTrustedEvent(first.start.node, new Event("selectstart", { bubbles: true, cancelable: true }), time)) return null;
  // A listener can reflow the paragraph, move the target or remove its frame.
  if (!target.isConnected || target.ownerDocument !== document || !document.defaultView) return null;
  if (anchor === null) shift = false;
  const repeated = shift && !directionless ? selectionPress(document) : null;
  const unit = hitUnit(target, x, y, repeated?.clickCount ?? (shift ? 1 : clickCount), anchor);
  if (!unit) return null;
  if (repeated !== null) {
    const press = { target, host: editingHostFor(repeated.base.start.node), directionless, ...repeated };
    extendPress(press, unit, time);
    return press;
  }
  const liveAnchor = shift ? documentSelectionAnchor(document, unit.start) : null;
  const start = liveAnchor ?? besideBoundary(unit.start, true);
  const end = liveAnchor ?? besideBoundary(unit.end, true);
  // Pressed between hosts, with no text on this side of them to anchor in.
  if (start === null || end === null) {
    documentSelection(document).removeAllRanges();
    return null;
  }
  const base = { start, end };
  const press = { target, host: editingHostFor(base.start.node), clickCount: shift ? 1 : clickCount, directionless, base };
  const spaced = os === "windows" && clickCount === 2 && !shift ? hitUnit(target, x, y, clickCount, null, true) : null;
  extendPress(press, liveAnchor ? unit : spaced ?? base, time);
  return press;
}

/** Whether a drag over an element leaves the selection alone. Editable content is always selectable. */
function unselectable(hit: Element): boolean {
  for (let element: Element | null = hit; element !== null && !isEditable(element); element = element.parentElement) {
    const value = computed(element, "user-select");
    if (value !== "auto") return value === "none";
  }
  return false;
}

export function updateDocumentPress(press: DocumentPress, hit: Element | null, x: number, y: number, time: number): void {
  const { target, base } = press;
  const document = target.ownerDocument;
  if (!target.isConnected || [base.start, base.end].some(p => !p.node.isConnected || p.offset > nodeLength(p.node))) return;
  // A page that drops the selection during a drag, as a grid does to select cells, ends it.
  if (documentSelection(document).rangeCount === 0 || hit !== null && unselectable(hit)) return;
  const unit = hitFrom(press.host, hit ?? press.host ?? document.documentElement ?? target, x, y, press.clickCount, base.start);
  // A selection stays in the tree it started in, with a shadow tree inside of it as one piece.
  const root = nodeRoot(base.start.node);
  const inTree = ({ node, offset, upstream }: Point): Point | null => {
    const point = scopedPoint(node, offset, root);
    return point && { node: point[0], offset: point[1], upstream };
  };
  const start = unit && inTree(unit.start), end = unit && inTree(unit.end);
  if (start && end) extendPress(press, { start, end }, time);
}
