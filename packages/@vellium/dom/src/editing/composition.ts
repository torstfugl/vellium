// SPDX-License-Identifier: MIT
// IME composition in an editing host, with the events Chromium sends.

import type { Document, Element, ImeKind, Node, Text } from "../document.js";
import { CompositionEvent, dispatchTrustedEvent, InputEvent } from "../events.js";
import { comparePoints, newRange, StaticRange } from "../range.js";
import type { Range } from "../range.js";
import { documentSelection, publishComposition } from "../selection.js";
import { blockOf } from "./copy.js";
import { deleteSelection } from "./delete.js";
import { closeStep, recordEdit } from "./history.js";
import { insertText, typingRange } from "./insert.js";
import { edge } from "./pointer.js";
import { beside, isText, settleSpaces } from "./text.js";
import { isPlaintext, revealCaret, selectedRange, typeText } from "./typing.js";

type Session = {
  host: Element;
  /** The text being composed, once some is in the document. */
  range: Range | null;
  text: string;
};
const sessions = new WeakMap<Document, Session>();

export function hostComposing(document: Document): boolean {
  return sessions.has(document);
}

function fire(host: Element, type: string, data: string, time?: number): void {
  dispatchTrustedEvent(host, new CompositionEvent(type, {
    data, bubbles: true, cancelable: true, composed: true, view: host.ownerDocument.defaultView,
  }), time);
}

/** The composed text's range, unless the page replaced the text it was in. */
function composed({ host, range }: Session): Range | null {
  return range !== null && !range.collapsed && isText(range.startContainer) && range.startContainer === range.endContainer &&
    host.contains(range.startContainer) ? range : null;
}

function begin(host: Element, time: number): Session {
  const session: Session = { host, range: null, text: "" };
  sessions.set(host.ownerDocument, session);
  fire(host, "compositionstart", documentSelection(host.ownerDocument).toString(), time);
  return session;
}

/** End the composition and keep its text, as when the host loses the focus. */
export function finishHostComposition(document: Document, time?: number): void {
  const session = sessions.get(document);
  if (session === undefined) return;
  sessions.delete(document);
  closeStep(session.host);
  publishComposition(document, null);
  if (session.host.isConnected) fire(session.host, "compositionend", session.text, time);
}

/** Unlike typing, a composition over whole lines, as three clicks select them, does not take the last line break. */
function withoutLastBreak(range: Range, host: Element): Range {
  const { startContainer, startOffset, endContainer, endOffset } = range;
  const block = blockOf(endContainer, host);
  if (block === host || block.contains(startContainer) || beside([endContainer, endOffset], block, false) !== null) return range;
  let before: Node = block;
  while (before !== host && before.previousSibling === null) before = before.parentNode!;
  if (before === host) return range;
  const { node, offset } = edge(before.previousSibling!, false);
  return comparePoints(node, offset, startContainer, startOffset) < 0 ? range :
    newRange(host.ownerDocument, startContainer, startOffset, node, offset);
}

/** Put the text in place of what was composed, or else of the selection. */
function replace(session: Session, text: string, caret: readonly [number, number]): boolean {
  const { host } = session;
  const document = host.ownerDocument;
  const held = composed(session);
  if (text === "") {
    session.range = null;
    publishComposition(document, null);
    if (held !== null) deleteSelection(held, host);
    return held !== null;
  }
  let node: Text;
  let start: number;
  if (held !== null) {
    [node, start] = [held.startContainer as Text, held.startOffset];
    const length = held.endOffset - start;
    if (node.data.slice(start, start + length) !== text) node.replaceData(start, length, text);
    settleSpaces(node, start + text.length, host);
  } else {
    const selected = selectedRange(host);
    if (selected === null) return false;
    [node, start] = insertText(withoutLastBreak(selected, host), host, text);
  }
  session.range = newRange(document, node, start, node, start + text.length);
  const [anchor, focus] = caret.map(offset => start + Math.min(offset, text.length));
  documentSelection(document).setBaseAndExtent(node, anchor, node, focus);
  publishComposition(document, session.range);
  return true;
}

function update(session: Session, text: string, caret: readonly [number, number], time: number): void {
  const { host } = session;
  const document = host.ownerDocument;
  const live = () => sessions.get(document) === session && selectedRange(host) !== null;
  const held = composed(session);
  if (held !== null) documentSelection(document).setBaseAndExtent(held.startContainer, held.startOffset, held.endContainer, held.endOffset);
  if (!live()) return;
  fire(host, "compositionupdate", text, time);
  if (!live()) return;
  const init = { inputType: "insertCompositionText", isComposing: true, bubbles: true, composed: true };
  dispatchTrustedEvent(host, new InputEvent("beforeinput", {
    ...init, data: text, targetRanges: isPlaintext(host) ? [] : [new StaticRange(typingRange(selectedRange(host)!, host))],
  }), time);
  if (!live() || !recordEdit(host, "insert", () => replace(session, text, caret), held !== null)) return;
  session.text = text;
  dispatchTrustedEvent(host, new InputEvent("input", { ...init, data: text === "" ? null : text }), time);
  revealCaret(host);
}

/** Apply one IME event to a focused host. Returns whether a listener canceled it. */
export function composeInHost(host: Element, kind: ImeKind, text: string,
                              selection: readonly [number, number] | null, time: number): boolean {
  const document = host.ownerDocument;
  let session = sessions.get(document);
  if (session !== undefined && session.range !== null && composed(session) === null) {
    // The page replaced the composed text, so what follows composes anew.
    finishHostComposition(document, time);
    session = undefined;
  }
  if (kind === "start") {
    if (session === undefined) begin(host, time);
    return false;
  }
  if (kind === "commit" && session === undefined) return text !== "" && typeText(host, text, time);
  // A selection that went elsewhere ends the composition where it is.
  if (session !== undefined && selectedRange(host) === null) {
    finishHostComposition(document, time);
    return false;
  }
  if (kind !== "end" && (session !== undefined || text !== "")) {
    session ??= begin(host, time);
    update(session, text, kind === "update" && selection !== null ? selection : [text.length, text.length], time);
  } else if (session !== undefined && session.text !== "") update(session, "", [0, 0], time);
  // An empty composition is over, though its input method may begin another.
  if (kind !== "update" || text === "") finishHostComposition(document, time);
  return false;
}
