// SPDX-License-Identifier: MIT
// Undo and redo in an editing host: the tree changes of each edit, and the selections around them.

import { dispatchTrustedEvent, InputEvent } from "../events.js";
import type { Element, Node } from "../document.js";
import { MutationObserver } from "../mutation.js";
import { nodeLength, StaticRange } from "../range.js";
import { documentSelection } from "../selection.js";
import { editingState } from "./host.js";
import { isElement, isText } from "./text.js";

/** What an edit does. Typing joins the step before it, until the selection moves. */
export type EditKind = "insert" | "delete" | "other";
type Ends = readonly [anchor: Node, anchorOffset: number, focus: Node, focusOffset: number];
type Change =
  | { target: Node; before: string; after: string }
  | { target: Element; attribute: string; before: string | null; after: string | null }
  | { target: Node; added: Node[]; removed: Node[]; next: Node | null };
type Step = { kind: EditKind; changes: Change[]; before: Ends | null; after: Ends | null };
type History = { undo: Step[]; redo: Step[]; open: boolean };

const histories = new WeakMap<Element, History>();
const LIMIT = 1000;

function ends(host: Element): Ends | null {
  const { anchorNode, anchorOffset, focusNode, focusOffset } = documentSelection(host.ownerDocument);
  return anchorNode === null || focusNode === null ? null : [anchorNode, anchorOffset, focusNode, focusOffset];
}

const same = (a: Ends | null, b: Ends | null): boolean => a !== null && b !== null && a.every((value, index) => value === b[index]);

/** The changes an edit made, with the value each one left behind. */
function changesOf(records: ReturnType<MutationObserver["takeRecords"]>): Change[] {
  const later = new Map<Node, Map<string | null, string | null>>();
  return records.reverse().map(({ type, target, attributeName, oldValue, addedNodes, removedNodes, nextSibling }): Change => {
    if (type === "childList") return { target, added: [...addedNodes], removed: [...removedNodes], next: nextSibling };
    const values = later.get(target) ?? new Map<string | null, string | null>();
    later.set(target, values);
    const after = values.has(attributeName) ? values.get(attributeName)! :
      isElement(target) ? target.getAttribute(attributeName!) : target.nodeValue;
    values.set(attributeName, oldValue);
    return isElement(target) ? { target, attribute: attributeName!, before: oldValue, after } :
      { target, before: oldValue ?? "", after: after ?? "" };
  }).reverse();
}

/** Run an edit of the host and remember how to take it back. Returns what it returned. */
export function recordEdit(host: Element, kind: EditKind, apply: () => boolean, joins = false): boolean {
  const before = ends(host);
  const observer = new MutationObserver(() => {});
  observer.observe(host, { subtree: true, childList: true, characterDataOldValue: true, attributeOldValue: true });
  const changed = apply();
  const changes = changesOf(observer.takeRecords());
  observer.disconnect();
  if (changes.length === 0) return changed;
  const history = histories.get(host) ?? { undo: [], redo: [], open: false };
  histories.set(host, history);
  const last = history.undo.at(-1);
  // A deletion right after typed text is a step of its own, as in Chromium.
  if (last !== undefined && history.open && (joins || kind !== "other" && last.kind !== "other" &&
      !(last.kind === "insert" && kind === "delete") && same(last.after, before))) {
    last.changes.push(...changes);
    last.after = ends(host);
    last.kind = kind;
  } else {
    history.undo.push({ kind, changes, before, after: ends(host) });
    if (history.undo.length > LIMIT) history.undo.shift();
  }
  history.open = true;
  history.redo.length = 0;
  return changed;
}

/** Take one change back, or make it again. False where the page changed the same nodes since. */
function apply(change: Change, host: Element, redo: boolean): boolean {
  const { target } = change;
  if (!host.contains(target)) return false;
  if ("added" in change) {
    const [out, into] = redo ? [change.removed, change.added] : [change.added, change.removed];
    const { next } = change;
    if (out.some(node => node.parentNode !== target) || next !== null && next.parentNode !== target) return false;
    for (const node of out) (node as Node & { remove(): void }).remove();
    for (const node of into) target.insertBefore(node, next);
    return true;
  }
  const [from, to] = redo ? [change.before, change.after] : [change.after, change.before];
  if ("attribute" in change) {
    if (change.target.getAttribute(change.attribute) !== from) return false;
    if (to === null) change.target.removeAttribute(change.attribute);
    else change.target.setAttribute(change.attribute, to);
    return true;
  }
  if (!isText(target) || target.data !== from) return false;
  target.data = to!;
  return true;
}

function replay(step: Step, host: Element, redo: boolean): boolean {
  const changes = redo ? step.changes : step.changes.toReversed();
  const failed = changes.findIndex(change => !apply(change, host, redo));
  if (failed === -1) return true;
  for (const change of changes.slice(0, failed).reverse()) apply(change, host, !redo);
  return false;
}

/** Undo or redo the host's last step, with the events around it. Returns whether a listener canceled it. */
export function replayHistory(host: Element, redo: boolean, time: number): boolean {
  const history = histories.get(host);
  if (history === undefined || (redo ? history.redo : history.undo).length === 0) return false;
  const { ownerDocument } = host;
  const init = { inputType: redo ? "historyRedo" : "historyUndo", bubbles: true, composed: true };
  const selection = documentSelection(ownerDocument);
  const targetRanges = editingState(host) === "plaintext-only" || selection.rangeCount === 0 ? [] : [new StaticRange(selection.getRangeAt(0))];
  if (!dispatchTrustedEvent(host, new InputEvent("beforeinput", { ...init, cancelable: true, targetRanges }), time)) return true;
  // A listener may have ended editing or edited the host itself.
  const state = editingState(host);
  const [from, to] = redo ? [history.redo, history.undo] : [history.undo, history.redo];
  const step = from.pop();
  if (step === undefined || !host.isConnected || state !== "true" && state !== "plaintext-only") return false;
  history.open = false;
  if (!replay(step, host, redo)) {
    histories.delete(host);
    return false;
  }
  to.push(step);
  const at = redo ? step.after : step.before;
  if (at !== null && host.contains(at[0]) && host.contains(at[2]) && at[1] <= nodeLength(at[0]) && at[3] <= nodeLength(at[2])) {
    selection.setBaseAndExtent(...at);
  }
  dispatchTrustedEvent(host, new InputEvent("input", init), time);
  return false;
}
