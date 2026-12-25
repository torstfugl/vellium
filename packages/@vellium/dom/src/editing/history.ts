// SPDX-License-Identifier: MIT
// Undo and redo in an editing host: the tree changes of each edit, and the selections around them.

import { dispatchTrustedEvent, InputEvent } from "../events.js";
import { childrenOf } from "../document.js";
import type { Element, Node, Text } from "../document.js";
import { MutationObserver } from "../mutation.js";
import { nodeLength, StaticRange } from "../range.js";
import { documentSelection, selectionEdited } from "../selection.js";
import { blockOf } from "./copy.js";
import { editingState } from "./host.js";
import { canonicalCaret, isText } from "./text.js";

/**
 * What an edit does. Typing joins the step before it, until the selection
 * moves. "delete" is Backspace, and "erase" deletes more than a character.
 */
export type EditKind = "insert" | "delete" | "deleteForward" | "erase" | "other";
type Ends = readonly [anchor: Node, anchorOffset: number, focus: Node, focusOffset: number];
type Change = {
  target: Node;
  /** Whether the target was in the host before and after the edit, once either is known. */
  inside: { before?: boolean; after?: boolean };
} & (
  | { attribute: string | null; before: string | null; after: string | null }
  /** The children between two siblings the edit left alone. A null list belongs to an element the edit made. */
  | { previous: Node | null; next: Node | null; before: Node[] | null; after: Node[] }
);
/** The edits of a step, in order. */
type Step = { kind: EditKind; edits: Change[][]; before: Ends | null; after: Ends | null };
type History = { undo: Step[]; redo: Step[]; open: boolean };

const histories = new WeakMap<Element, History>();
const LIMIT = 1000;

function ends(host: Element): Ends | null {
  const { anchorNode, anchorOffset, focusNode, focusOffset } = documentSelection(host.ownerDocument);
  return anchorNode === null || focusNode === null ? null : [anchorNode, anchorOffset, focusNode, focusOffset];
}

function valueOf(target: Node, attribute: string | null): string | null {
  return attribute === null ? target.nodeValue : (target as Element).getAttribute(attribute);
}

/** The children a node had at some point, each by the one before and the one after it. Null is both ends. */
type Links = { previous: Map<Node | null, Node | null>; next: Map<Node | null, Node | null> };

function link({ previous, next }: Links, before: Node | null, after: Node | null): void {
  next.set(before, after);
  previous.set(after, before);
}

function linksOf(nodes: readonly Node[]): Links {
  const links: Links = { previous: new Map(), next: new Map() };
  let last: Node | null = null;
  for (const node of nodes) {
    link(links, last, node);
    last = node;
  }
  link(links, last, null);
  return links;
}

/** Takes one change to a child list back. */
function unwind(links: Links, added: Iterable<Node>, removed: Iterable<Node>, nextSibling: Node | null): void {
  for (const node of added) {
    if (!links.next.has(node)) continue;
    link(links, links.previous.get(node)!, links.next.get(node)!);
    links.previous.delete(node);
    links.next.delete(node);
  }
  const after = links.next.has(nextSibling) ? nextSibling : null;
  let last = links.previous.get(after)!;
  for (const node of removed) {
    link(links, last, node);
    last = node;
  }
  link(links, last, after);
}

function nodesOf({ next }: Links): Node[] {
  const nodes: Node[] = [];
  for (let node = next.get(null)!; node !== null; node = next.get(node)!) nodes.push(node);
  return nodes;
}

const same = (a: Ends | null, b: Ends | null): boolean => a !== null && b !== null && a.every((value, index) => value === b[index]);

/** What an edit changed, by node. An edit builds and rearranges elements outside the host too, so the order says nothing. */
function changesOf(records: ReturnType<MutationObserver["takeRecords"]>, host: Element): Change[] {
  const changes: Change[] = [];
  const lists = new Map<Node, Links | null>();
  const values = new Map<Node, Set<string | null>>();
  const known = new Set<Node>();
  const made = new Set<Node>();
  const insideNow = (target: Node) => ({ after: host.contains(target) });
  for (const { type, target, attributeName, oldValue, addedNodes, removedNodes } of records) {
    if (type === "childList") {
      lists.set(target, null);
      for (const node of removedNodes) known.add(node);
      for (const node of addedNodes) if (!known.has(node)) made.add(node);
      continue;
    }
    const seen = values.get(target) ?? new Set<string | null>();
    values.set(target, seen);
    if (seen.has(attributeName)) continue;
    seen.add(attributeName);
    changes.push({ target, attribute: attributeName, before: oldValue, after: valueOf(target, attributeName), inside: insideNow(target) });
  }
  for (const target of lists.keys()) lists.set(target, linksOf(childrenOf(target)));
  for (const { type, target, addedNodes, removedNodes, nextSibling } of records.toReversed()) {
    if (type === "childList") unwind(lists.get(target)!, addedNodes, removedNodes, nextSibling);
  }
  for (const node of made) {
    lists.delete(node);
    if (isText(node)) continue;
    const after = [...childrenOf(node)];
    changes.push({ target: node, previous: null, next: null, before: null, after, inside: insideNow(node) });
    // A set visits what is added to it on the way.
    for (const child of after) if (!known.has(child)) made.add(child);
  }
  for (const [target, links] of lists) {
    const before = nodesOf(links!);
    const after = childrenOf(target);
    const shorter = Math.min(before.length, after.length);
    let start = 0;
    let end = 0;
    while (start < shorter && before[start] === after[start]) start++;
    while (end < shorter - start && before[before.length - 1 - end] === after[after.length - 1 - end]) end++;
    if (start === before.length && start === after.length) continue;
    changes.push({ target, previous: after[start - 1] ?? null, next: after[after.length - end] ?? null,
      before: before.slice(start, before.length - end), after: after.slice(start, after.length - end), inside: insideNow(target) });
  }
  return changes;
}

/** What comes next is a step of its own. */
export function closeStep(host: Element): void {
  const history = histories.get(host);
  if (history !== undefined) history.open = false;
}

/** Run an edit of the host and remember how to take it back. Returns what it returned. */
export function recordEdit(host: Element, kind: EditKind, apply: () => boolean, joins = false): boolean {
  const before = ends(host);
  const observer = new MutationObserver(() => {});
  observer.observe(host, { subtree: true, childList: true, characterDataOldValue: true, attributeOldValue: true });
  const changed = apply();
  const changes = changesOf(observer.takeRecords(), host);
  observer.disconnect();
  if (changes.length === 0) return changed;
  const after = ends(host);
  if (before !== null && !same(before, after)) selectionEdited(host.ownerDocument);
  const history = histories.get(host) ?? { undo: [], redo: [], open: false };
  histories.set(host, history);
  const last = history.undo.at(-1);
  // As in Chromium, Backspace after something else is a step of its own, which typing then joins.
  const continues = kind === "delete" ? last?.kind === kind : kind === "insert" || kind === "deleteForward";
  if (last !== undefined && history.open && (joins || continues && last.kind !== "other" && same(last.after, before))) {
    last.edits.push(changes);
    last.after = after;
    last.kind = kind;
  } else {
    history.undo.push({ kind, edits: [changes], before, after });
    if (history.undo.length > LIMIT) history.undo.shift();
  }
  history.open = true;
  history.redo.length = 0;
  return changed;
}

/** Whether a change's target still is as an edit, or its undoing, left it. */
function untouched(change: Change, host: Element, side: "before" | "after"): boolean {
  const { target } = change;
  if (change.inside[side] === true && !host.contains(target)) return false;
  if ("attribute" in change) return valueOf(target, change.attribute) === change[side];
  const nodes = change[side];
  if (nodes === null) return true;
  let node = change.previous === null ? target.firstChild : change.previous.nextSibling;
  if (change.previous !== null && change.previous.parentNode !== target) return false;
  for (const expected of nodes) {
    if (node !== expected) return false;
    node = node.nextSibling;
  }
  return node === change.next;
}

/** Take one edit back, or make it again. False where the page changed the same nodes since. */
function apply(changes: Change[], host: Element, redo: boolean): boolean {
  const [from, to] = redo ? ["before", "after"] as const : ["after", "before"] as const;
  if (!changes.every(change => untouched(change, host, from))) return false;
  // Every node leaves its place before any takes a new one, so none is put inside itself.
  for (const change of changes) {
    if ("attribute" in change || change[to] === null) continue;
    for (const node of change[from] ?? [...childrenOf(change.target)]) change.target.removeChild(node);
  }
  for (const change of changes) {
    const { target } = change;
    if (!("attribute" in change)) {
      for (const node of change[to] ?? []) target.insertBefore(node, change.next);
    } else if (change.attribute === null) (target as Text).data = change[to]!;
    else if (change[to] === null) (target as Element).removeAttribute(change.attribute);
    else (target as Element).setAttribute(change.attribute, change[to]);
  }
  for (const change of changes) change.inside[to] = host.contains(change.target);
  return true;
}

function replay(step: Step, host: Element, redo: boolean): boolean {
  const edits = redo ? step.edits : step.edits.toReversed();
  const failed = edits.findIndex(changes => !apply(changes, host, redo));
  if (failed === -1) return true;
  for (const changes of edits.slice(0, failed).reverse()) apply(changes, host, !redo);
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
  const before = ends(host);
  if (!replay(step, host, redo)) {
    histories.delete(host);
    return false;
  }
  to.push(step);
  const at = redo ? step.after : step.before;
  if (at !== null && host.contains(at[0]) && host.contains(at[2]) && at[1] <= nodeLength(at[0]) && at[3] <= nodeLength(at[2])) {
    const caret = at[0] === at[2] && at[1] === at[3] ? canonicalCaret([at[0], at[1]], blockOf(at[0], host)) : null;
    if (caret !== null) selection.collapse(...caret);
    else selection.setBaseAndExtent(...at);
  }
  if (before !== null && !same(before, ends(host))) selectionEdited(ownerDocument);
  dispatchTrustedEvent(host, new InputEvent("input", init), time);
  return false;
}
