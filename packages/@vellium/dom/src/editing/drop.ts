// SPDX-License-Identifier: MIT
// Dragging selected text, and what a drop puts in an editing host.

import { focusFromPointer } from "../document.js";
import type { Document, Element } from "../document.js";
import type { DataTransfer } from "../clipboard.js";
import { dispatchTrustedEvent, InputEvent } from "../events.js";
import { newRange, StaticRange } from "../range.js";
import type { Range } from "../range.js";
import { documentSelection } from "../selection.js";
import { documentClip, selectionMarkup } from "./copy.js";
import { deleteSelection } from "./delete.js";
import { recordEdit } from "./history.js";
import { editingHostFor } from "./host.js";
import { insertAtSelection } from "./paste.js";
import { isPlaintext } from "./typing.js";

/** What a drag of the selection carries. */
export type SelectionDrag = { markup: string; text: string; range: Range; host: Element | null };

type Boxed = Range & { getClientRects?(): Iterable<{ left: number; top: number; right: number; bottom: number }> };

/** The selection as a drag that a press at a point on it may start. */
export function selectionDragAt(document: Document, x: number, y: number): SelectionDrag | null {
  const clip = documentClip(document);
  if (clip === null || clip.range.collapsed) return null;
  const rects = (clip.range as Boxed).getClientRects?.() ?? [];
  if (![...rects].some(rect => x >= rect.left && x < rect.right && y >= rect.top && y < rect.bottom)) return null;
  return { markup: selectionMarkup(clip.range), text: documentSelection(document).toString(), range: clip.range, host: clip.host };
}

/** Whether a drop on an element edits the host around it. */
export function acceptsDrop(target: Element, types: readonly string[]): boolean {
  return editingHostFor(target) !== null && (types.includes("text/plain") || types.includes("text/html"));
}

export function caretAt(document: Document, x: number, y: number): Range | null {
  const at = (document as Document & {
    caretPositionFromPoint?(x: number, y: number): { offsetNode: Parameters<typeof newRange>[1]; offset: number } | null;
  }).caretPositionFromPoint?.(x, y) ?? null;
  return at && newRange(document, at.offsetNode, at.offset, at.offsetNode, at.offset);
}

/** Take out what a move dragged from an editing host. Returns whether it went. */
export function takeMoved({ host, range }: SelectionDrag, time?: number): boolean {
  if (!host?.isConnected || !host.contains(range.commonAncestorContainer)) return false;
  const init = { inputType: "deleteByDrag", bubbles: true, composed: true };
  const targetRanges = isPlaintext(host) ? [] : [new StaticRange(range)];
  if (!dispatchTrustedEvent(host, new InputEvent("beforeinput", { ...init, cancelable: true, targetRanges }), time)) return false;
  recordEdit(host, "other", () => { deleteSelection(range, host); return true; });
  dispatchTrustedEvent(host, new InputEvent("input", init), time);
  return true;
}

/**
 * The default action of a drop: take out what a move dragged, then insert the
 * data where it was dropped and select it. Returns whether anything changed.
 */
export function dropIntoHost(target: Element, transfer: DataTransfer, x: number, y: number,
                             moved: SelectionDrag | null, time?: number): boolean {
  const document = target.ownerDocument;
  const host = editingHostFor(target);
  const at = caretAt(document, x, y);
  const usable = () => host !== null && at !== null && host.isConnected && editingHostFor(at.startContainer) === host;
  if (host === null || at === null || !usable()) return false;
  if (moved !== null && moved.range.comparePoint(at.startContainer, at.startOffset) === 0) return false;
  const fire = (type: string, on: Element, init: ConstructorParameters<typeof InputEvent>[1]): boolean =>
    dispatchTrustedEvent(on, new InputEvent(type, { ...init, bubbles: true, composed: true, cancelable: type === "beforeinput" }), time);
  const ranges = (range: Range, owner: Element) => isPlaintext(owner) ? [] : [new StaticRange(range)];

  const taken = moved !== null && takeMoved(moved, time) && moved.host === host;
  if (!usable()) return true;
  const plaintext = isPlaintext(host);
  const text = transfer.types.includes("text/plain") ? transfer.getData("text/plain") : null;
  const html = !plaintext && transfer.types.includes("text/html") ? transfer.getData("text/html") : null;
  const selection = documentSelection(document);
  focusFromPointer(document, host, time ?? 0);
  selection.collapse(at.startContainer, at.startOffset);
  const init = { inputType: "insertFromDrop", ...(plaintext ? { data: text } : { dataTransfer: transfer }) };
  if (!fire("beforeinput", target.isConnected ? target : host, { ...init, targetRanges: ranges(at, host) }) || !usable()) return true;
  const insert = () => insertAtSelection(host, at, (text ?? "").replace(/\r\n?/g, "\n"), html, plaintext);
  if (!recordEdit(host, "other", insert, taken)) return true;
  selection.setBaseAndExtent(at.startContainer, at.startOffset, selection.focusNode!, selection.focusOffset);
  fire("input", host, init);
  return true;
}
