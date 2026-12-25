// SPDX-License-Identifier: MIT
// The Selection API: one selection per document, holding a live Range, and
// the selectionchange events for the document and for text controls.

import { initialNavigation, measureMove, revealMove } from "./editing/movement.js";
import type { Navigation, Point, RepeatedPress } from "./editing/movement.js";
import { childrenOf, DocumentType, expectNode, focusedElement, focusSelectedHost, HTMLInputElement, implementsNode, journalFor, nativeRead, nodeId, queueDocumentTask, shadowHostOf, shadowIncludingContains, shadowIncludingRoot, Text, textOf } from "./document.js";
import type { Document, Element, HTMLElement, HTMLTextAreaElement, Node } from "./document.js";
import { editingHostFor, firstEditingPoint } from "./editing/host.js";
import { dispatchTrustedEvent, DOMException, Event, runDispatchTask } from "./events.js";
import type { DocumentSelection } from "./journal.js";
import { shared } from "./related-realms.js";
import { comparePoints, isRange, newRange, nodeIndex, nodeLength, nodeRoot, Range, StaticRange, watchRange } from "./range.js";

type TextControl = HTMLInputElement | HTMLTextAreaElement;
type ControlSelection = { start: number; end: number; direction: "forward" | "backward" };
type State = {
  document: Document;
  /** The selection as it is, for the editing code. */
  object?: Selection;
  /** The selection as each tree sees it. */
  scoped: WeakMap<Node, Selection>;
  /** A script set it through the document's Selection, which then has the points as they were given. */
  asGiven: boolean;
  range: Range | null;
  backward: boolean;
  // Chromium keeps a text control's selection inside the control; the
  // selection then shows a caret before the control in its parent.
  control: TextControl | null;
  inControl: ControlSelection;
  scheduled: boolean;
  navigation: Navigation;
  structureChanged: boolean;
  published: DocumentSelection | null;
  /** The text an IME is composing in an editing host. */
  composition: Range | null;
  /** Focus is moving for a pointer selection that goes on from this one. */
  extending: boolean;
  /** How often the selection has moved. */
  moves: number;
};

const states = shared("selection.states", () => new WeakMap<Document, State>());
const scheduledControls = new WeakSet<Element>();
const token = Symbol("Selection constructor");

function fail(name: string, message: string): never { throw new DOMException(message, name); }

function stateOf(document: Document): State {
  let state = states.get(document);
  if (state === undefined) {
    state = { document, scoped: new WeakMap(), asGiven: false, range: null, backward: false, control: null, inControl: { start: 0, end: 0, direction: "forward" }, scheduled: false,
      navigation: initialNavigation, structureChanged: false, published: null, composition: null, extending: false, moves: 0 };
    states.set(document, state);
  }
  return state;
}

/** What a range reads as on screen, which a Range's own text content is not. */
function renderedText(range: Range): string {
  try {
    return nativeRead(range.startContainer, 18, [range.startOffset, nodeId(range.endContainer), range.endOffset]) as string;
  } catch (error) {
    // A DOM without layout has only the range's text content.
    if (error instanceof DOMException && error.name === "NotSupportedError") return range.toString();
    throw error;
  }
}

/** The document's selection wherever it is. Internal to vellium-dom. */
export function documentSelection(document: Document): Selection {
  const state = stateOf(document);
  return state.object ??= new Selection(token, state, null);
}

/** What getSelection() of a document or a shadow root returns. */
export function scopedSelection(document: Document, scope: Node): Selection {
  const { scoped } = stateOf(document);
  let selection = scoped.get(scope);
  if (selection === undefined) scoped.set(scope, selection = new Selection(token, stateOf(document), scope));
  return selection;
}

const inDocument = (state: State, node: Node): boolean => shadowIncludingRoot(node) === state.document;

/** A boundary point as a tree sees it: one in a shadow tree inside of it is beside the host. */
export function scopedPoint(node: Node, offset: number, scope: Node, after = false): [Node, number] | null {
  for (let root = nodeRoot(node); root !== scope; root = nodeRoot(node)) {
    const host = shadowHostOf(root);
    if (host === null || host.parentNode === null) return null;
    offset = nodeIndex(host) + (after ? 1 : 0);
    node = host.parentNode;
  }
  return [node, offset];
}

/** The selection's range while it is in the document, after dropping a text control that moved away. */
function current(state: State): Range | null {
  const { range, control } = state;
  if (range === null || !inDocument(state, range.startContainer)) return null;
  if (control !== null) {
    const parent = control.parentNode;
    if (parent === null || !inDocument(state, parent) || range.startContainer !== parent ||
        range.endContainer !== parent || range.startOffset !== nodeIndex(control) || !range.collapsed) state.control = null;
  }
  return range;
}

/** Publish before synchronous layout or event handlers can observe new boundaries. */
export function publishSelection(document: Document): void {
  const state = states.get(document);
  if (!state) return;
  const journal = journalFor(document);
  if (!journal) return;
  const range = document.defaultView === null ? null : current(state);
  const previous = state.published;
  let next: DocumentSelection | null = null;
  if (range && state.control === null) {
    const anchor = state.backward ? range.endContainer : range.startContainer;
    const focus = state.backward ? range.startContainer : range.endContainer;
    const active = focusedElement(document, false);
    const host = active && editingHostFor(focus) === active ? nodeId(active) : 0;
    const composed = state.composition;
    // An edit moves the selection's range and this one in turn, so this one can still be too long.
    const composition = composed !== null && !composed.collapsed && composed.startContainer === focus && composed.endContainer === focus &&
      composed.endOffset <= nodeLength(focus) ? [composed.startOffset, composed.endOffset] as const : null;
    next = { anchor: nodeId(anchor), anchorOffset: state.backward ? range.endOffset : range.startOffset,
      focus: nodeId(focus), focusOffset: state.backward ? range.startOffset : range.endOffset,
      host, caret: host !== 0 && range.collapsed, upstream: state.navigation.upstream, ...composition && { composition } };
    if (previous && previous.anchor === next.anchor && previous.anchorOffset === next.anchorOffset &&
        previous.focus === next.focus && previous.focusOffset === next.focusOffset && previous.host === host &&
        previous.caret === next.caret && previous.upstream === next.upstream &&
        previous.composition?.[0] === composition?.[0] && previous.composition?.[1] === composition?.[1]) return;
  } else if (previous === null) return;
  journal.documentSelection(next);
  state.published = next;
}

/** Underline a range as IME text, or nothing. */
export function publishComposition(document: Document, range: Range | null): void {
  const state = stateOf(document);
  if (state.composition === range) return;
  state.composition = range;
  publishSelection(document);
}

/** Structural range fixups precede the Insert/Remove record that makes their new offset valid. */
export function selectionTreeChanged(document: Document): void {
  const state = states.get(document);
  if (state && (state.structureChanged || state.control !== null)) {
    state.structureChanged = false;
    publishSelection(document);
  }
}

/** Whether the selection stands at a text control, which it finds by its index. */
export function selectionAtControl(document: Document): boolean {
  return (states.get(document)?.control ?? null) !== null;
}

/** A visual line or bidi boundary may have two caret positions at the same DOM offset. */
export function setSelectionFocusAffinity(document: Document, upstream: boolean): void {
  const state = states.get(document);
  if (state?.range && state.navigation.upstream !== upstream) {
    state.navigation = { ...state.navigation, upstream, anchorUpstream: state.range.collapsed ? upstream : state.navigation.anchorUpstream };
    publishSelection(document);
  }
}

/**
 * An edit in a host moved the selection. Its live range may already be where
 * the edit puts it, so the edit has to say.
 */
export function selectionEdited(document: Document): void {
  scheduleDocument(stateOf(document));
}

function snapshot(state: State): readonly unknown[] {
  const range = current(state);
  if (range === null) return [];
  return [state.control, state.backward, range.startContainer, range.startOffset, range.endContainer, range.endOffset];
}

function scheduleDocument(state: State): void {
  if (state.scheduled) return;
  state.scheduled = true;
  queueDocumentTask(state.document, () => {
    state.scheduled = false;
    runDispatchTask(() => dispatchTrustedEvent(state.document, new Event("selectionchange")));
  });
}

let held: TextControl | null = null;

/** Goes up whenever the selection moves, so that something can last until then. */
export function selectionMoves(document: Document): number { return stateOf(document).moves; }

/** Runs an edit without a selectionchange for what the selection passes on the way. */
export function holdSelectionChange<T>(control: TextControl, edit: () => T): T {
  const outer = held;
  held = control;
  try {
    return edit();
  } finally {
    held = outer;
  }
}

export function scheduleControl(control: TextControl): void {
  if (held === control || scheduledControls.has(control)) return;
  scheduledControls.add(control);
  queueDocumentTask(control.ownerDocument, () => {
    scheduledControls.delete(control);
    runDispatchTask(() => dispatchTrustedEvent(control, new Event("selectionchange", { bubbles: true })));
  });
}

function associate(state: State, range: Range | null, backward: boolean, control: TextControl | null = null, navigation = initialNavigation): void {
  if (state.range !== null) watchRange(state.range, undefined);
  state.range = range;
  state.backward = backward;
  state.control = control;
  state.navigation = navigation;
  if (range !== null) watchRange(range, cause => {
    state.navigation = initialNavigation;
    if (cause === "script") rangeChanged(state, range);
    else if (cause === "childList") state.structureChanged = true;
    else {
      state.moves++;
      publishSelection(state.document);
      scheduleDocument(state);
    }
  });
}

/** A script moved the selection's range with a Range method. */
function rangeChanged(state: State, range: Range): void {
  if (state.range !== range) return;
  state.moves++;
  // Chromium reselects the range from its start to its end.
  state.control = null;
  state.navigation = initialNavigation;
  state.backward = false;
  // Chromium drops a selection whose range leaves the document.
  if (!inDocument(state, range.startContainer)) associate(state, null, false);
  publishSelection(state.document);
  scheduleDocument(state);
}

const differs = (a: readonly unknown[], b: readonly unknown[]): boolean =>
  a.length !== b.length || a.some((value, index) => value !== b[index]);

/** Sets the selection's range, firing selectionchange when the selection actually changed. */
function select(state: State, range: Range | null, backward = false, navigation = initialNavigation): boolean {
  const before = snapshot(state);
  state.asGiven = false;
  associate(state, range, backward, null, navigation);
  publishSelection(state.document);
  const changed = differs(before, snapshot(state));
  if (changed) {
    state.moves++;
    scheduleDocument(state);
  }
  return changed;
}

/**
 * When a script changes the selection, Chromium focuses the editing host its
 * anchor is in, or else the one it starts in. Moving a Range does not.
 */
function focusScriptSelection(state: State): void {
  const range = current(state);
  if (range === null) return;
  const anchor = state.backward ? range.endContainer : range.startContainer;
  const host = editingHostFor(anchor) ?? editingHostFor(range.startContainer);
  if (host !== null) focusSelectedHost(state.document, host as HTMLElement);
}

/** Set the selection for a Selection API call. */
function selectFromScript(state: State, range: Range, backward: boolean, scope: Node | null): void {
  const changed = select(state, range, backward);
  state.asGiven = scope === state.document;
  if (changed) focusScriptSelection(state);
}

export function moveDocumentSelection(document: Document, alter: string, direction: string, granularity: string, reveal: boolean): boolean {
  const state = stateOf(document);
  const range = current(state);
  if (range === null || state.control !== null) return false;
  const selection = documentSelection(document);
  const anchor = { node: selection.anchorNode!, offset: selection.anchorOffset, upstream: state.navigation.anchorUpstream };
  const from = { node: selection.focusNode!, offset: selection.focusOffset, upstream: state.navigation.upstream };
  const host = editingHostFor(from.node);
  if (reveal && (host === null || host !== focusedElement(document, false))) return false;
  if (reveal && granularity === "paragraphboundary") return moveToParagraphEdge(document, host!, alter, direction);
  const moved = measureMove(document, anchor, from, host, alter, direction, granularity, state.navigation.xHint);
  if (moved === null) return false;
  const focus = moved.focus;
  if (reveal && alter === "extend" && !startsSelection(document, focus)) return true;
  applyDocumentSelection(document, alter === "extend" ? moved.canonicalAnchor ?? anchor : focus, focus, moved.xHint);
  if (reveal && host !== null) revealMove(host, focus);
  return true;
}

/** Ask the page before a key turns the caret into a selection. */
function startsSelection(document: Document, focus: Point): boolean {
  const { anchorNode, isCollapsed, focusNode, focusOffset } = documentSelection(document);
  if (!isCollapsed || anchorNode === null || focus.node === focusNode && focus.offset === focusOffset) return true;
  return dispatchTrustedEvent(anchorNode, new Event("selectstart", { bubbles: true, cancelable: true, composed: true })) &&
    documentSelection(document).anchorNode === anchorNode;
}

/**
 * The macOS keys to a paragraph's start or end act on that end of the
 * selection, whichever way it runs. Extending keeps the other end and the
 * direction.
 */
function moveToParagraphEdge(document: Document, host: Element, alter: string, direction: string): boolean {
  const state = stateOf(document);
  const selection = documentSelection(document);
  const anchor = { node: selection.anchorNode!, offset: selection.anchorOffset, upstream: state.navigation.anchorUpstream };
  const focus = { node: selection.focusNode!, offset: selection.focusOffset, upstream: state.navigation.upstream };
  const [start, end] = state.backward ? [focus, anchor] : [anchor, focus];
  const forward = direction === "forward";
  const [from, kept] = forward ? [end, start] : [start, end];
  const moved = measureMove(document, selection.isCollapsed ? from : kept, from, host, alter, direction, "paragraphboundary", null);
  if (moved === null) return false;
  const to = moved.focus;
  if (alter === "extend" && !startsSelection(document, to)) return true;
  if (alter !== "extend") applyDocumentSelection(document, to, to, moved.xHint);
  else if (selection.isCollapsed) applyDocumentSelection(document, from, to, moved.xHint);
  else if (state.backward === forward) applyDocumentSelection(document, to, kept, moved.xHint);
  else applyDocumentSelection(document, kept, to, moved.xHint);
  revealMove(host, to);
  return true;
}

/** Apply a resolved pointer or navigation result through the document's associated Range. */
export function applyDocumentSelection(document: Document, base: Point, focus: Point, xHint: number | null, directionless = false, press?: RepeatedPress): void {
  const state = stateOf(document);
  const selection = documentSelection(document);
  const navigation = { anchorUpstream: base.upstream, upstream: focus.upstream, xHint, directionless, press };
  if (state.control === null && base.node === selection.anchorNode && base.offset === selection.anchorOffset &&
      focus.node === selection.focusNode && focus.offset === selection.focusOffset) {
    state.navigation = navigation;
    publishSelection(document);
  } else {
    const backward = comparePoints(focus.node, focus.offset, base.node, base.offset) < 0;
    const next = backward ? newRange(document, focus.node, focus.offset, base.node, base.offset) :
      newRange(document, base.node, base.offset, focus.node, focus.offset);
    select(state, next, backward, navigation);
  }
}

/** The repeated click that made the selection, if nothing changed it since. */
export function selectionPress(document: Document): RepeatedPress | null {
  const { range, control, navigation } = stateOf(document);
  return range === null || control !== null ? null : navigation.press ?? null;
}

export function documentSelectionAnchor(document: Document, hit?: Point): Point | null {
  const state = stateOf(document);
  const selection = documentSelection(document);
  if (!selection.anchorNode || state.control) return null;
  const anchor = { node: selection.anchorNode, offset: selection.anchorOffset, upstream: state.navigation.anchorUpstream };
  if (!hit || !state.navigation.directionless || !selection.focusNode || selection.isCollapsed) return anchor;
  // A directionless macOS drag extends whichever end is closer to the click.
  const focus = { node: selection.focusNode, offset: selection.focusOffset, upstream: state.navigation.upstream };
  const [start, end] = state.backward ? [focus, anchor] : [anchor, focus];
  if (comparePoints(hit.node, hit.offset, start.node, start.offset) <= 0) return end;
  if (comparePoints(hit.node, hit.offset, end.node, end.offset) >= 0) return start;
  const length = (a: Point, b: Point) => (nativeRead(a.node, 18, [a.offset, nodeId(b.node), b.offset]) as string).length;
  return length(start, hit) < length(hit, end) ? end : start;
}

function collapsedAt(state: State, node: Node, offset: number): Range {
  return newRange(state.document, node, offset, node, offset);
}

function checkPoint(node: Node, offset: number): void {
  if (implementsNode(node, DocumentType)) fail("InvalidNodeTypeError", "A selection boundary cannot be a doctype");
  if (offset > nodeLength(node)) fail("IndexSizeError", "The offset exceeds the node's length");
}

function controlText(control: TextControl, { start, end }: ControlSelection): string {
  const length = textOf(control).length;
  const from = Math.min(start, length);
  const to = Math.min(end, length);
  if (implementsNode(control, HTMLInputElement) && control.type === "password") return "•".repeat(to - from);
  return textOf(control).slice(from, to);
}

function enterControl(state: State, control: TextControl, selection: ControlSelection): void {
  const parent = control.parentNode;
  if (parent === null) return;
  associate(state, collapsedAt(state, parent, nodeIndex(control)), false, control);
  state.inControl = { ...selection };
  publishSelection(state.document);
}

export function editingHostFocused(host: Element, read: Parameters<typeof firstEditingPoint>[1]): void {
  const document = host.ownerDocument;
  if (document.defaultView === null || !host.isConnected) return;
  const state = stateOf(document);
  if (state.extending) return;
  const range = current(state);
  // Chromium keeps a selection that starts, or was started, in the host.
  if (range && state.control === null && (editingHostFor(range.startContainer) === host ||
      editingHostFor(state.backward ? range.endContainer : range.startContainer) === host)) return;
  const [node, offset] = firstEditingPoint(host, read);
  select(state, collapsedAt(state, node, offset));
}

/** Move focus for a press that extends the selection, which focusing a host must not replace. */
export function extendingSelection(document: Document, focus: () => void): void {
  const state = stateOf(document);
  state.extending = true;
  try { focus(); }
  finally { state.extending = false; }
}

/** Focus moved into a text control, so the document selection moves into it too. */
export function textControlFocused(control: TextControl, selection: ControlSelection): void {
  const document = control.ownerDocument;
  if (document.defaultView === null) return;
  enterControl(stateOf(document), control, selection);
  scheduleControl(control);
}

/** A text control's selection changed; a focused control also carries the document selection. */
export function textControlSelectionChanged(control: TextControl, selection: ControlSelection): void {
  scheduleControl(control);
  const document = control.ownerDocument;
  if (document.defaultView === null || focusedElement(document) !== control) return;
  enterControl(stateOf(document), control, selection);
}

export class Selection {
  #state: State;
  /** The tree that this object shows, or null for the editing code. */
  #scope: Node | null;

  constructor(key: symbol, state: State, scope: Node | null) {
    if (key !== token) throw new TypeError("Illegal constructor");
    this.#state = state;
    this.#scope = scope;
  }

  #point(node: Node, offset: number): [Node, number] | [null, 0] {
    const scope = this.#scope;
    return scope === null || this.#state.asGiven && scope === this.#state.document ? [node, offset] : scopedPoint(node, offset, scope) ?? [null, 0];
  }

  #anchor(): [Node, number] | [null, 0] {
    const range = current(this.#state);
    if (range === null) return [null, 0];
    return this.#state.backward ? this.#point(range.endContainer, range.endOffset) : this.#point(range.startContainer, range.startOffset);
  }

  #focus(): [Node, number] | [null, 0] {
    const range = current(this.#state);
    if (range === null) return [null, 0];
    return this.#state.backward ? this.#point(range.startContainer, range.startOffset) : this.#point(range.endContainer, range.endOffset);
  }

  get anchorNode(): Node | null { return this.#anchor()[0]; }
  get anchorOffset(): number { return this.#anchor()[1]; }
  get focusNode(): Node | null { return this.#focus()[0]; }
  get focusOffset(): number { return this.#focus()[1]; }
  get baseNode(): Node | null { return this.anchorNode; }
  get baseOffset(): number { return this.anchorOffset; }
  get extentNode(): Node | null { return this.focusNode; }
  get extentOffset(): number { return this.focusOffset; }

  get isCollapsed(): boolean {
    const [anchor, anchorOffset] = this.#anchor();
    const [focus, focusOffset] = this.#focus();
    return anchor === focus && anchorOffset === focusOffset;
  }

  get rangeCount(): number { return this.#anchor()[0] === null ? 0 : 1; }

  get type(): string {
    const state = this.#state;
    const range = current(state);
    if (range === null || this.rangeCount === 0) return "None";
    if (state.control !== null) return state.inControl.start === state.inControl.end ? "Caret" : "Range";
    return range.collapsed ? "Caret" : "Range";
  }

  get direction(): string {
    const state = this.#state;
    const range = current(state);
    if (range === null) return "none";
    if (state.control !== null) return state.inControl.start === state.inControl.end ? "none" : state.inControl.direction;
    // Chromium reports a collapsed selection as directionless.
    if (range.collapsed || state.navigation.directionless) return "none";
    return state.backward ? "backward" : "forward";
  }

  getRangeAt(index: number): Range {
    if (arguments.length < 1) throw new TypeError("getRangeAt requires an index");
    const range = current(this.#state);
    const [node, offset] = this.#anchor();
    if (index >>> 0 !== 0 || range === null || node === null) fail("IndexSizeError", "The selection has no range at this index");
    return node === range.startContainer || node === range.endContainer ? range : collapsedAt(this.#state, node, offset);
  }

  addRange(range: Range): void {
    if (arguments.length < 1) throw new TypeError("addRange requires a range");
    if (!isRange(range)) throw new TypeError("Expected a Range");
    const state = this.#state;
    if (!inDocument(state, range.startContainer) || current(state) !== null) return;
    selectFromScript(state, range, false, this.#scope);
  }

  removeRange(range: Range): void {
    if (arguments.length < 1) throw new TypeError("removeRange requires a range");
    if (!isRange(range)) throw new TypeError("Expected a Range");
    const state = this.#state;
    if (state.range !== range) fail("NotFoundError", "The range is not the selection's range");
    select(state, null);
  }

  modify(alter = "", direction = "", granularity = ""): void {
    const operation = String(alter).toLowerCase();
    const travel = String(direction).toLowerCase();
    const unit = String(granularity).toLowerCase();
    if ((operation !== "move" && operation !== "extend") ||
        !["forward", "backward", "left", "right"].includes(travel) ||
        !["character", "word", "sentence", "line", "paragraph", "lineboundary", "sentenceboundary", "paragraphboundary", "documentboundary"].includes(unit)) return;
    const before = snapshot(this.#state);
    moveDocumentSelection(this.#state.document, operation, travel, unit, false);
    if (differs(before, snapshot(this.#state))) focusScriptSelection(this.#state);
  }

  removeAllRanges(): void {
    if (this.#state.range !== null) select(this.#state, null);
  }

  empty(): void { this.removeAllRanges(); }

  collapse(node: Node | null, offset = 0): void {
    if (arguments.length < 1) throw new TypeError("collapse requires a node");
    this.#collapse(node, offset);
  }

  setPosition(node: Node | null, offset = 0): void {
    if (arguments.length < 1) throw new TypeError("setPosition requires a node");
    this.#collapse(node, offset);
  }

  #collapse(node: Node | null, offset: number): void {
    if (node === null || node === undefined) {
      this.removeAllRanges();
      return;
    }
    expectNode(node);
    offset >>>= 0;
    checkPoint(node, offset);
    const state = this.#state;
    if (!inDocument(state, node)) return;
    selectFromScript(state, collapsedAt(state, node, offset), false, this.#scope);
  }

  collapseToStart(): void {
    const state = this.#state;
    const range = current(state);
    if (range === null) fail("InvalidStateError", "The selection is empty");
    selectFromScript(state, collapsedAt(state, range.startContainer, range.startOffset), false, this.#scope);
  }

  collapseToEnd(): void {
    const state = this.#state;
    const range = current(state);
    if (range === null) fail("InvalidStateError", "The selection is empty");
    selectFromScript(state, collapsedAt(state, range.endContainer, range.endOffset), false, this.#scope);
  }

  extend(node: Node, offset = 0): void {
    if (arguments.length < 1) throw new TypeError("extend requires a node");
    expectNode(node);
    offset >>>= 0;
    const state = this.#state;
    if (!inDocument(state, node)) return;
    const range = current(state);
    if (range === null) fail("InvalidStateError", "The selection is empty");
    checkPoint(node, offset);
    const [anchorNode, anchorOffset] = state.backward ? [range.endContainer, range.endOffset] : [range.startContainer, range.startOffset];
    // A range stays in one tree.
    if (nodeRoot(node) !== nodeRoot(anchorNode)) return;
    const backward = comparePoints(node, offset, anchorNode, anchorOffset) < 0;
    selectFromScript(state, backward ? newRange(state.document, node, offset, anchorNode, anchorOffset) :
      newRange(state.document, anchorNode, anchorOffset, node, offset), backward, this.#scope);
  }

  setBaseAndExtent(anchorNode: Node, anchorOffset: number, focusNode: Node, focusOffset: number): void {
    if (arguments.length < 4) throw new TypeError("setBaseAndExtent requires two nodes and two offsets");
    expectNode(anchorNode);
    anchorOffset >>>= 0;
    expectNode(focusNode);
    focusOffset >>>= 0;
    if (anchorOffset > nodeLength(anchorNode) || focusOffset > nodeLength(focusNode)) {
      fail("IndexSizeError", "The offset exceeds the node's length");
    }
    const state = this.#state;
    if (!inDocument(state, anchorNode) || nodeRoot(anchorNode) !== nodeRoot(focusNode)) return;
    checkPoint(anchorNode, anchorOffset);
    checkPoint(focusNode, focusOffset);
    const backward = comparePoints(focusNode, focusOffset, anchorNode, anchorOffset) < 0;
    selectFromScript(state, backward ? newRange(state.document, focusNode, focusOffset, anchorNode, anchorOffset) :
      newRange(state.document, anchorNode, anchorOffset, focusNode, focusOffset), backward, this.#scope);
  }

  selectAllChildren(node: Node): void {
    if (arguments.length < 1) throw new TypeError("selectAllChildren requires a node");
    expectNode(node);
    if (implementsNode(node, DocumentType)) fail("InvalidNodeTypeError", "Cannot select the children of a doctype");
    const state = this.#state;
    if (!inDocument(state, node)) return;
    selectFromScript(state, newRange(state.document, node, 0, node, childrenOf(node).length), false, this.#scope);
  }

  deleteFromDocument(): void {
    const state = this.#state;
    const range = current(state);
    // Like Chromium, a selection inside a text control leaves the control's value alone.
    if (range !== null && state.control === null) range.deleteContents();
  }

  containsNode(node: Node, allowPartialContainment = false): boolean {
    if (arguments.length < 1) throw new TypeError("containsNode requires a node");
    expectNode(node);
    const state = this.#state;
    const range = current(state);
    if (range === null || state.control !== null || nodeRoot(node) !== nodeRoot(range.startContainer)) return false;
    const parent = node.parentNode;
    if (parent === null) return false;
    // Chromium's test: compare the node's place in its parent with the range,
    // and count a partially selected Text node as contained.
    const index = nodeIndex(node);
    const { startContainer, startOffset, endContainer, endOffset } = range;
    if (comparePoints(parent, index, startContainer, startOffset) >= 0 &&
        comparePoints(parent, index + 1, endContainer, endOffset) <= 0) return true;
    if (comparePoints(parent, index, endContainer, endOffset) > 0 ||
        comparePoints(parent, index + 1, startContainer, startOffset) < 0) return false;
    return Boolean(allowPartialContainment) || implementsNode(node, Text);
  }

  getComposedRanges(options?: { shadowRoots?: Iterable<Node> } | null): StaticRange[] {
    const state = this.#state;
    const range = current(state);
    if (range === null || this.rangeCount === 0) return [];
    // A text control's selection is rescoped to the control itself, as its own shadow tree.
    if (state.control !== null) {
      const index = range.startOffset;
      return [new StaticRange({ startContainer: range.startContainer, startOffset: index, endContainer: range.startContainer, endOffset: index + 1 })];
    }
    // It shows the points in the shadow trees that the caller knows, and those in others beside their hosts.
    const known = new Set<Node>(options?.shadowRoots ?? []);
    let scope = nodeRoot(range.startContainer);
    for (let root = scope; ; root = nodeRoot(shadowHostOf(root)!)) {
      if (shadowHostOf(root) === null) break;
      if (![...known].some(each => shadowIncludingContains(root, each))) scope = nodeRoot(shadowHostOf(root)!);
    }
    const [startContainer, startOffset] = scopedPoint(range.startContainer, range.startOffset, scope)!;
    const [endContainer, endOffset] = scopedPoint(range.endContainer, range.endOffset, scope, true)!;
    return [new StaticRange({ startContainer, startOffset, endContainer, endOffset })];
  }

  toString(): string {
    const state = this.#state;
    const range = current(state);
    if (range === null) return "";
    if (state.control !== null) return controlText(state.control, state.inControl);
    return range.collapsed ? "" : renderedText(range);
  }
}
