// SPDX-License-Identifier: MIT

import { AttributeList } from "./attribute-list.js";
import { createRecords } from "./records.js";
import { shared, sharedSymbol } from "./related-realms.js";

import { DOMMatrix, DOMPoint, DOMRect, DOMRectList, installGeometry, rectList } from "./geometry.js";
import type { Rect } from "./geometry.js";
import { canvasContext, canvasDataURL, canvasToBlob, resizeCanvas } from "./canvas.js";
import type { CanvasRenderingContext2D } from "./canvas.js";

import { AtomKind, ElementState, FocusFlags, Journal, NO_STRING, NodeType, Opcode, RECORD_BYTES, SELECTION_BACKWARD, SELECTION_KEEP_SCROLL, SELECTION_UPSTREAM, STYLE_IMPORTANT } from "./journal.js";
import type { JournalAtom } from "./journal.js";
import {
  CompositionEvent, createLegacyEvent, CustomEvent, defaultPassive, dispatchTrustedEvent, DOMException,
  ErrorEvent, BeforeUnloadEvent, PromiseRejectionEvent, Event, eventActivation, EventTarget, eventParent, FocusEvent, InputDeviceCapabilities, InputEvent, installShadowTrees, installDocumentWindow,
  KeyboardEvent, listenerFlagsChanged, MouseEvent, nodeTarget, observeListenerFlags, PointerEvent, ProgressEvent, retarget, SubmitEvent, ToggleEvent, UIEvent,
  WheelEvent, Window,
} from "./events.js";
import { dataset, DOMTokenList, HTMLCollection, NodeList } from "./collections.js";
import { reflectedEvent } from "./handlers.js";
import { FileList, fileList } from "./file-list.js";
import { backspaceStart, clusterEnd, clusterStart, lineEnd, lineStart } from "./editing/characters.js";
import { runTextCommand, textCommand } from "./editing/commands.js";
import { composeInHost, finishHostComposition, hostComposing } from "./editing/composition.js";
import { computed, documentClip } from "./editing/copy.js";
import { replayHistory } from "./editing/history.js";
import { editingKeybinding } from "./editing/keybindings.js";
import type { EditingCommand } from "./editing/keybindings.js";
import { editingHostFor, editingState, inputMode, isEditable, isEditingHost, setEditingState } from "./editing/host.js";
import { selectAllContents, selectAllRange } from "./editing/select-all.js";
import { selectedRange } from "./editing/typing.js";
import { clickedText, moveWord } from "./editing/words.js";
import { renderedInnerText } from "./inner-text.js";
import { sameFile } from "./disk.js";
import { blobData } from "./fetch.js";
import type { FileSystemEntry } from "./file-entries.js";
import type { DOMFile } from "./file-list.js";
import { AbortController, AbortSignal } from "./abort.js";
import { consumeUserActivation, hasTransientActivation } from "./activation.js";
import { closePopup } from "./control-popup.js";
import { controlOf, inputAround, syncControl } from "./input-controls.js";
import type { HostOS } from "./navigator-identity.js";
import { endListBox, listBoxStops, selectAllIn, selectedInListBox } from "./list-box.js";
import { isListBox, openList, selectBlurred, selectKey } from "./select-list.js";
import { openSuggestions, watchSuggestions } from "./suggestions.js";
import { isDateType, sanitizeDate } from "./input-values.js";
import { computedStyle, CSSStyleDeclaration, type InlineStyle, type StyleChanges } from "./style.js";
import { hasNodeIterators, NodeFilter, NodeIterator, nodeIterator, nodeIteratorsBeforeRemove, TreeWalker, treeWalker } from "./tree-walker.js";
import { MutationObserver, MutationRecord, observeDetachedSubtree, observing, queueMutation, signalSlotChange } from "./mutation.js";
import {
  AbstractRange, createRange, installRangeGeometry, NodeRange, Range, rangesAfterInsert, rangesBeforeRemove, rangesMergeText,
  rangesReplaceData, rangesSplitText, StaticRange,
} from "./range.js";
import { documentSelection, editingHostFocused, holdSelectionChange, publishSelection, scheduleControl, scopedSelection, Selection, selectionAtControl, selectionTreeChanged, textControlFocused, textControlSelectionChanged } from "./selection.js";
import {
  ceReactions, ceWrap, customElementAdopted, customElementAttributeChanged, customElementInserted, customElementRemoved, isFormAssociated,
  customElementsActive, enqueueUpgrade, htmlElementConstructor, installCustomElements, isValidCustomElementName,
  lookupDefinition, markCustom, markFailed, reportException, withCEReactions,
} from "./custom-elements.js";
import { highlightRanges } from "./highlight.js";
import { serializeXML, serializeXMLChildren } from "./xml-serializer.js";
import { createRenderProbe, installRenderSignal } from "./render-hook.js";
import type { CustomElementDefinition } from "./custom-elements.js";

import {
  createSheet, CSSConditionRule, CSSContainerRule, CSSCounterStyleRule, CSSFontFaceRule, CSSGroupingRule, CSSImportRule, CSSKeyframeRule, CSSKeyframesRule,
  CSSLayerBlockRule, CSSLayerStatementRule, CSSMediaRule, CSSNamespaceRule, CSSNestedDeclarations, CSSPropertyRule, CSSRule, CSSRuleList,
  CSSScopeRule, CSSStartingStyleRule,
  CSSStyleRule, StyleSheet, CSSStyleSheet, CSSSupportsRule, detachSheet, installConstructedSheets, isConstructed, MediaList, styleSheetList,
  StyleSheetList,
} from "./stylesheet.js";
import type { Constructed } from "./stylesheet.js";
import { identity4, translation, type Matrix4 } from "./matrix.js";
import { ownTransform, svgInterfaces, svgMatrix, svgString, svgTransforms, viewBoxTransform } from "./svg.js";
import type { SVGAnimatedLength, SVGAnimatedRect, SVGAnimatedString, SVGAnimatedTransformList, SVGSource } from "./svg.js";

const HTML_NAMESPACE = "http://www.w3.org/1999/xhtml";
const SVG_NAMESPACE = "http://www.w3.org/2000/svg";
const XML_NAMESPACE = "http://www.w3.org/XML/1998/namespace";
const XMLNS_NAMESPACE = "http://www.w3.org/2000/xmlns/";
const MAX_SLOT = 0x00ff_ffff;
const ELEMENT = 1;
const ATTRIBUTE = 2;
const TEXT = 3;

type QuirksMode = 0 | 1 | 2;
type NamedProperty = (node: Node, name: string) => unknown;
type ReadyState = "loading" | "interactive" | "complete";
type BootstrapBatch = readonly [records: ArrayBuffer, strings: readonly string[]];
/** The atoms that the last journal with a name gave it. The journal is told by its serial, which keeps nothing alive. */
type Interned = { journal: number; atom: number };

/** What attributes are called. All of one name share it. */
type AttributeName = Interned & {
  readonly name: string;
  readonly localName: string;
  readonly prefix: string | null;
  readonly namespaceURI: string | null;
  /** The key in an `AttributeList`. */
  readonly key: string;
};

/** Never changed, so an element and its clones can share it. */
class Attribute {
  constructor(readonly of: AttributeName, readonly value: string) {}
  get name(): string { return this.of.name; }
  get localName(): string { return this.of.localName; }
  get prefix(): string | null { return this.of.prefix; }
  get namespaceURI(): string | null { return this.of.namespaceURI; }
}

/** What an element is called. All elements of one name share it. */
type ElementName = Interned & {
  readonly localName: string; readonly namespaceURI: string | null; readonly prefix: string | null;
  namespaceAtom: number;
};
const htmlNames = new Map<string, ElementName>();
const svgNames = new Map<string, ElementName>();

function elementName(localName: string, namespaceURI: string | null, prefix: string | null): ElementName {
  const known = prefix !== null ? undefined : namespaceURI === HTML_NAMESPACE ? htmlNames : namespaceURI === SVG_NAMESPACE ? svgNames : undefined;
  let name = known?.get(localName);
  if (name === undefined) {
    name = { localName, namespaceURI, prefix, journal: 0, atom: 0, namespaceAtom: 0 };
    // Script can make up names without end.
    if (known !== undefined && known.size < 512) known.set(localName, name);
  }
  return name;
}

/** The objects by which script sees parts of a node, made when it first asks for them. */
type Views = {
  childNodes?: NodeList<Node>;
  children?: HTMLCollection<Element>;
  classList?: DOMTokenList;
  part?: DOMTokenList;
  style?: CSSStyleDeclaration;
  dataset?: Record<string, string>;
  attributes?: NamedNodeMap;
  /** The elements among the children, when something has asked for them. */
  childElements?: readonly Element[];
  /** Whether the style attribute waits for `syncStyle`. */
  unsyncedStyle: boolean;
};

type NodeState = {
  editable?: boolean;
  interfaces: Map<string, Function>;
  /** The engine's number for it, or 0 while it is unsent or its document has no engine. */
  id: number;
  type: number;
  /** Elements have one. */
  name: ElementName | undefined;
  owner: Document | null;
  parent: Node | null;
  /** The node, or one in it, does something when it is inserted or removed. */
  reacts: boolean;
  /** Where it last was among its parent's children, which can be out of date. */
  place: number;
  /** Read it by `childList`, as the children can be `unbuilt`. */
  children?: Node[];
  value: string | null;
  templateContent?: true;
  /** Whether it is among the `roots` of its tracker. */
  noted: boolean;
  /** Stands for the tree of this root while the tree is dormant. */
  dormant: DormantTree | undefined;
  attributes?: AttributeList<Attribute>;
  views?: Views;
  /** A shadow root's host. */
  host?: Element;
  /** The shadow root an element hosts. */
  shadow?: ShadowRoot;
  /** The slot a slottable is assigned to. */
  assignedSlot?: HTMLSlotElement | null;
  /** The slot whose assign() lists this slottable. */
  manualSlot?: HTMLSlotElement | null;
};
const nodes = shared("document.nodes", () => createRecords<Node, NodeState>());
const nodeInterfaces = new Map<string, Function>();
const interfaceNames = new WeakMap<Function, string>();

/** Web IDL accepts a wrapper created in a different same-origin realm. */
export function implementsNode<T>(value: unknown, type: Function & { prototype: T }): value is T {
  if (value instanceof type) return true;
  const interfaces = nodes.find(value)?.interfaces;
  if (!interfaces || interfaces === nodeInterfaces) return false;
  const name = interfaceNames.get(type);
  const foreign = name && interfaces.get(name);
  return !!foreign && value instanceof foreign;
}

const noChildren: readonly Node[] = [];
/**
 * Stands for the children of a node that only the engine has so far. It made
 * them from HTML, and they get their objects when something first asks for them.
 * Until then nothing can have changed them. They are plain elements, texts and
 * comments, so what looks for a certain kind of element can leave them out.
 */
const unbuilt = shared("document.unbuilt", (): Node[] => []);
const buildChildren: unique symbol = sharedSymbol("document.buildChildren") as typeof buildChildren;

/**
 * What some page of these realms has made, so that others skip its bookkeeping.
 * The hidden shadow trees of controls do not count: no script reaches their slots.
 */
const made = shared("document.made", () => ({ selects: false, shadows: false }));

type Allocator = { nextSlot: number };
const allocators = new WeakMap<Journal, Allocator>();
/**
 * A tree that is in no document and that nothing changed for a while. Parents
 * and children keep each other, so it is garbage as a whole or not at all, and
 * one weak reference to its root stands for all of it.
 */
type DormantTree = {
  tracker: NodeTracker;
  root: WeakRef<Node>;
  /** The ids of its nodes, parents first, or last once it was collected. Empty while the tree is awake. */
  ids: number[];
  /** How many nodes it had when it last was dormant. */
  size: number;
  /** How many of those that it has have no object. */
  unbuilt: number;
};
export type NodeTracker = {
  journal: Journal;
  /** The engine keeps this document until the isolate is torn down. */
  documentId: number;
  /** By slot: a node in a document or in a tree that is awake, or `unbuilt`, else its dormant tree. */
  slots: (Node | DormantTree | typeof unbuilt | undefined)[];
  cleanup: FinalizationRegistry<DormantTree>;
  /** Trees that were collected, for the engine to release. */
  collected: DormantTree[];
  /** Whether an idle callback is to release them. */
  releasing: boolean;
  /** Nodes that may be the root of a tree that is awake. Each such root is in here. */
  roots: Node[];
  settling: boolean;
  /** Whether there ever were nodes without objects. */
  deferred?: boolean;
  whenIdle?: WhenIdle;
  decodingImages?: Set<HTMLImageElement>;
};

function createTracker(journal: Journal, documentId: number): NodeTracker {
  return { journal, documentId, slots: [], cleanup: new FinalizationRegistry(treeCollected), collected: [], releasing: false, roots: [], settling: false };
}

/** Runs a callback in an idle period, or once the timeout has passed. */
type WhenIdle = (callback: () => void, options: { timeout: number }) => unknown;

/** Nodes released in one idle callback, which takes a few milliseconds. */
const RELEASED_AT_ONCE = 1024;
/** With more slots than this, new nodes take those of collected ones, so many at once, before any more. */
const MANY_SLOTS = 0x8_0000;
const RELEASED_FOR_NEW = 64;

/** Nodes looked at before the task that made or removed them ends. More of them wait for an idle period. */
const SETTLED_AT_ONCE = 16_384;
/** A tree of more nodes that was dormant before waits for an idle period, as what changed it may go on. */
const SETTLED_AGAIN_AT_ONCE = 512;

// One garbage collection can find a whole document of nodes, and V8 reports
// them all in one task. Releasing them there would hold up input.
function treeCollected(tree: DormantTree): void {
  const { tracker } = tree;
  const { collected, whenIdle } = tracker;
  if (tree.ids.length === 0) return;
  tree.ids.reverse();
  collected.push(tree);
  if (whenIdle === undefined) releaseCollected(tracker, Infinity);
  else if (!tracker.releasing) releaseWhenIdle(tracker, whenIdle);
}

function releaseWhenIdle(tracker: NodeTracker, whenIdle: WhenIdle): void {
  tracker.releasing = true;
  whenIdle(() => {
    tracker.releasing = false;
    try {
      releaseCollected(tracker, RELEASED_AT_ONCE);
      tracker.journal.flush();
    } finally {
      if (tracker.collected.length !== 0) releaseWhenIdle(tracker, whenIdle);
    }
  }, { timeout: 1000 });
}

export function releaseNodesWhenIdle(document: Document, timing: { whenIdle: WhenIdle }): void {
  documents.get(document)!.journal!.nodes!.whenIdle = timing.whenIdle;
}

function releaseCollected(tracker: NodeTracker, limit: number): void {
  const { collected, journal, slots } = tracker;
  for (let tree = collected.at(-1); tree !== undefined && limit > 0; tree = collected.at(-1)) {
    // The mirror detaches the children of a node that it releases, so parents go first.
    const { ids } = tree;
    for (; limit > 0 && ids.length !== 0; limit--) {
      const id = ids.pop()!;
      journal.release(id);
      slots[id & MAX_SLOT] = undefined;
    }
    if (ids.length !== 0) continue;
    collected.pop();
    if (tree.unbuilt !== 0) engineOf(tracker).parsedGone!(tree.unbuilt);
  }
}

function rememberNode(journal: Journal | null, state: NodeState, node: Node): void {
  const tracker = journal?.nodes;
  if (tracker === undefined || state.id === 0) return;
  tracker.slots[state.id & MAX_SLOT] = node;
  if (state.parent === null) noteRoot(tracker, state, node);
}

/** Has the tree of a node with no parent looked at when the task ends. */
function noteRoot(tracker: NodeTracker, state: NodeState, node: Node): void {
  if (state.noted || state.id === 0) return;
  state.noted = true;
  tracker.roots.push(node);
  if (tracker.settling) return;
  tracker.settling = true;
  void settleAfterTask(tracker);
}

async function settleAfterTask(tracker: NodeTracker): Promise<void> {
  await undefined;
  settle(tracker, tracker.whenIdle);
}

/** Lets go of the trees that are in no document. Without `whenIdle` none is left for later. */
function settle(tracker: NodeTracker, whenIdle: WhenIdle | undefined): void {
  const { roots, slots } = tracker;
  const later: Node[] = [];
  let budget = whenIdle === undefined ? Infinity : SETTLED_AT_ONCE;
  tracker.roots = [];
  tracker.settling = false;
  for (const node of roots) {
    const state = nodeState(node);
    state.noted = false;
    const { id, dormant } = state;
    if (state.parent !== null || state.host !== undefined || id === tracker.documentId || slots[id & MAX_SLOT] !== node) continue;
    const limit = dormant !== undefined && dormant.size > SETTLED_AGAIN_AT_ONCE && whenIdle !== undefined ? 0 : budget;
    const tree = limit > 0 ? treeNodes(tracker, node, limit) : undefined;
    if (tree === undefined) {
      later.push(node);
      continue;
    }
    budget -= tree.built.length + tree.unbuilt.length;
    letGo(tracker, state, node, tree);
  }
  if (later.length === 0) return;
  for (const node of later) {
    nodeState(node).noted = true;
    tracker.roots.push(node);
  }
  tracker.settling = true;
  whenIdle!(() => settle(tracker, undefined), { timeout: 1000 });
}

/** The nodes of a tree: those with objects, parents first, and the ids of the others. */
type TreeNodes = { built: Node[]; unbuilt: number[] };

/** The nodes that are kept as long as the root of their tree is, or undefined for more than `limit`. */
function treeNodes(tracker: NodeTracker, root: Node, limit: number): TreeNodes | undefined {
  const built = [root], ids: number[] = [];
  for (let at = 0; at < built.length; at++) {
    if (built.length + ids.length > limit) return undefined;
    const { children, shadow, id } = nodeState(built[at]);
    if (shadow !== undefined) built.push(shadow);
    if (children === unbuilt) for (const below of engineOf(tracker).parsedIds!(id)) ids.push(below);
    else if (children !== undefined) for (const child of children) built.push(child);
  }
  return { built, unbuilt: ids };
}

function letGo(tracker: NodeTracker, state: NodeState, root: Node, tree: TreeNodes): void {
  let { dormant } = state;
  if (dormant?.tracker !== tracker) {
    dormant = state.dormant = { tracker, root: new WeakRef(root), ids: [], size: 0, unbuilt: 0 };
    tracker.cleanup.register(root, dormant);
  }
  const { ids } = dormant;
  dormant.size = tree.built.length + tree.unbuilt.length;
  dormant.unbuilt = tree.unbuilt.length;
  for (const node of tree.built) ids.push(nodeState(node).id);
  for (const id of tree.unbuilt) ids.push(id);
  for (const id of ids) tracker.slots[id & MAX_SLOT] = dormant;
}

/** Must run before a node of the tree gets or loses a parent, a child or its id. */
function wake(tracker: NodeTracker, state: NodeState, node: Node): void {
  if (state.id === 0) return;
  const entry = tracker.slots[state.id & MAX_SLOT];
  if (entry === node || entry === undefined) return;
  let root = node;
  for (let above: Node | undefined | null = node; above; above = nodeState(above).parent ?? nodeState(above).host) root = above;
  wakeTree(tracker, entry as DormantTree, root);
}

function wakeTree(tracker: NodeTracker, tree: DormantTree, root: Node): void {
  const { built, unbuilt: others } = treeNodes(tracker, root, Infinity)!;
  tree.ids = [];
  for (const node of built) tracker.slots[nodeState(node).id & MAX_SLOT] = node;
  for (const id of others) tracker.slots[id & MAX_SLOT] = unbuilt;
  noteRoot(tracker, nodeState(root), root);
}

/** The node of an id, unless the id is out of date. */
export function nodeById(journal: Journal | null, id: number): Node | undefined {
  const tracker = journal?.nodes;
  if (tracker === undefined) return undefined;
  const slot = id & MAX_SLOT;
  let entry = tracker.slots[slot];
  if (entry === undefined) return undefined;
  if (entry !== unbuilt && !nodes.has(entry)) {
    const tree = entry as DormantTree;
    const root = tree.root.deref();
    if (root === undefined) return undefined;
    wakeTree(tracker, tree, root);
    entry = tracker.slots[slot];
  }
  if (entry === unbuilt) {
    buildAround(tracker, id);
    entry = tracker.slots[slot];
  }
  return nodes.find(entry)?.id === id ? entry as Node : undefined;
}

/** The engine that has the nodes of a tracker. */
function engineOf(tracker: NodeTracker): DocumentBindings {
  return documents.get(tracker.slots[tracker.documentId & MAX_SLOT] as Document)!.bindings!;
}

/** Makes the object of a node that only the engine has, with those around it. */
function buildAround(tracker: NodeTracker, id: number): void {
  const { slots } = tracker;
  const above = engineOf(tracker).parsedAncestors!(id);
  let at = above.findIndex(ancestor => nodes.has(slots[ancestor & MAX_SLOT]));
  for (; at >= 0; at--) childrenOf(slots[above[at] & MAX_SLOT] as Node);
}

/** Makes the objects of all nodes, before the engine goes and leaves script with its tree. */
function buildAll({ slots, deferred }: NodeTracker): void {
  if (!deferred) return;
  for (const entry of slots) {
    if (entry === undefined || entry === unbuilt) continue;
    const isNode = nodes.has(entry);
    const root = isNode ? entry as Node : (entry as DormantTree).root.deref();
    if (root === undefined || isNode && nodeState(root).children !== unbuilt) continue;
    for (const node of shadowIncludingDescendants(root, childrenOf)) void node;
  }
}

type DocumentState = {
  /** Shift+Tab moves the focus, which enters an input with fields at its end. */
  tabBackwards?: boolean;
  /** The fields whose select event the next frame sends. */
  selected?: TextControl[];
  /** Whether execCommand is running. */
  executing?: boolean;
  modalDialogs?: HTMLDialogElement[];
  packedEditingRoots?: Element[];
  packedSelects?: HTMLSelectElement[];
  journal: Journal | null;
  allocator: Allocator | null;
  quirks: QuirksMode;
  html: boolean;
  contentType: string;
  view: EventTarget | null;
  frames?: FrameList;
  windowElements?: Map<string, Element[]>;
  frameOwner?: HTMLIFrameElement;
  browsingFocusRevision?: number;
  frameNetwork?: FrameNetwork;
  loaded?: () => void;
  parsed?: boolean;
  fallbackBase?: string;
  frameServiceBase?: string;
  baseElements?: boolean;
  loadScript?: (script: HTMLScriptElement) => void;
  /** The classic script that runs. */
  currentScript?: HTMLScriptElement | null;
  platform?: PlatformActions;
  navigateLink?: (url: string, target: string, rel: string) => void;
  active: FocusTarget | null;
  /** Where Tab goes on from while nothing has the focus: what had it last or was pressed since. */
  tabStart: Node | null;
  focusChain: Element[];
  focusRevision: number;
  focusVisible: boolean;
  /** A script focused the element and asked for no focus ring, so keys do not show it either. */
  focusHidden?: boolean;
  /** The host window has focus (true until the host says otherwise). */
  windowFocused?: boolean;
  /** The host window is shown and not occluded or minimised. */
  windowVisible?: boolean;
  keyboardModality: boolean;
  /** Whether a press was what focused an element last, and not Tab. */
  focusedByPress: boolean;
  inputDetached?: (child: Node) => void;
  inputWindowBlur?: () => void;
  url: string;
  ready: ReadyState;
  sheetOwners: Map<number, Element>;
  /** The `<style>` elements of the page that import other sheets. */
  importers?: HTMLStyleElement[];
  styleSheets?: StyleSheetList;
  cssom?: SheetHost;
  bindings?: DocumentBindings;
  /** The custom highlight ranges the engine paints. */
  highlights?: string;
};
type PlatformActions = {
  /** On macOS only the Command key makes a Select All shortcut. */
  mac?: boolean;
  windows?: boolean;
  clipboard?: (target: Element, key: string, time: number) => void;
  /** Asks for files, or with `folder` for one folder. */
  open?: (accept: string[], multiple: boolean, folder: boolean) => Promise<DOMFile[] | null>;
  /** Every file below a folder, or null for something else. */
  filesBelow?: (folder: DOMFile) => Promise<DOMFile[] | null>;
  save?: (url: string, name: string) => void;
  openExternal?: (url: string) => void;
  report: (error: unknown) => void;
};

export function installPlatformActions(document: Document, actions: PlatformActions): void {
  documents.get(document)!.platform = actions;
}

export function installLinkNavigation(document: Document, navigate: (url: string, target: string, rel: string) => void): void {
  documents.get(document)!.navigateLink = navigate;
}

export function openExternal(document: Document, url: string): void {
  documents.get(document)!.platform?.openExternal?.(url);
}

const documents = shared("document.documents", () => createRecords<Document, DocumentState>());
let realmDocument: Document | undefined;

/** The state behind a node. Exported for tests, which compare it with what the engine was sent. */
export const nodeState = nodes.get;

/** The children of a node by its state, with their objects. */
function childList(node: Node, state: NodeState): Node[] | undefined {
  const { children } = state;
  return children === unbuilt ? ownerOf(node)[buildChildren](node) : children;
}

export function childrenOf(node: Node): readonly Node[] { return childList(node, nodeState(node)) ?? noChildren; }

/** The children that can be of any kind: those that have objects. */
function knownChildren(node: Node): readonly Node[] {
  const { children = noChildren } = nodeState(node);
  return children;
}

// The links between nodes for vellium-dom itself. React Aria, for one, puts a getter
// of its own in place of `firstChild` of templates.
export function firstOf(node: Node): Node | null { return childrenOf(node)[0] ?? null; }
export function lastOf(node: Node): Node | null { return childrenOf(node).at(-1) ?? null; }
export function nextOf(node: Node): Node | null { return sibling(node, 1); }
export function previousOf(node: Node): Node | null { return sibling(node, -1); }
export function parentOf(node: Node): Node | null { return nodeState(node).parent; }

const NEAR = 32;
/** A node's index among the children of its parent, which it must have. */
export function childIndex(node: Node): number {
  const state = nodeState(node);
  const siblings = childrenOf(state.parent!);
  const { place } = state;
  if (siblings[place] === node) return place;
  // What was put in or taken out before it mostly moved it a few places.
  for (let distance = 1; distance <= NEAR; distance++) {
    if (siblings[place + distance] === node) return state.place = place + distance;
    if (place >= distance && siblings[place - distance] === node) return state.place = place - distance;
  }
  return state.place = siblings.indexOf(node);
}

/** The element children, kept until the child list changes. A loop over
 * `children[i]` reads them several times per step. They are the child list
 * itself where it has nothing else in it, so that most changes keep them. */
function childElements(node: Node): readonly Element[] {
  const state = nodeState(node);
  const views = viewsOf(node);
  if (views.childElements === undefined) {
    const children = childrenOf(node);
    const isElement = (child: Node): child is Element => nodeState(child).type === ELEMENT;
    views.childElements = children.every(isElement) ? children : children.filter(isElement);
  }
  return views.childElements;
}

/** Adds a child at the end and returns its index. */
function addLast(state: NodeState, child: Node): number {
  const children = state.children ?? noChildren;
  const count = children.length;
  if (count >= 4) return state.children!.push(child) - 1;
  // Most nodes have few children, and V8 makes room for 17 in a list that grows.
  const added = count === 0 ? [child] : count === 1 ? [children[0], child] :
    count === 2 ? [children[0], children[1], child] : [children[0], children[1], children[2], child];
  const { views } = state;
  if (views !== undefined && views.childElements === children) views.childElements = added as Element[];
  state.children = added;
  return count;
}

/** Forgets the element children of a node that lost a child or got the given one. */
function childListChanged(state: NodeState, added?: NodeState): void {
  const { views } = state;
  if (views !== undefined && (views.childElements !== state.children || added !== undefined && added.type !== ELEMENT)) views.childElements = undefined;
}

/** Only a document has no owner. */
export function ownerOf(node: Node): Document {
  return nodeState(node).owner ?? node as Document;
}

export function defaultDocument(): Document {
  return realmDocument ??= createDocument(new Journal());
}

function lowerAscii(text: string): string {
  return text.replace(/[A-Z]/g, (letter) => letter.toLowerCase());
}

const MAX_KNOWN_NAMES = 1024;
/** Lowercase names by those that script passed and that are valid. A page uses few, thousands of times. */
const elementNamesKnown = new Map<string, string>();
const attributeNamesKnown = new Map<string, AttributeName>();

function htmlName(name: string): string {
  let lower = elementNamesKnown.get(name);
  if (lower === undefined) {
    lower = validateLocalName(lowerAscii(name), true);
    if (elementNamesKnown.size < MAX_KNOWN_NAMES) elementNamesKnown.set(name, lower);
  }
  return lower;
}

/** The name of an attribute that `setAttribute` of an HTML element gets. */
function htmlAttributeName(name: string): AttributeName {
  let known = attributeNamesKnown.get(name);
  if (known === undefined) {
    known = plainName(validateLocalName(lowerAscii(name), false));
    if (attributeNamesKnown.size < MAX_KNOWN_NAMES) attributeNamesKnown.set(name, known);
  }
  return known;
}

/** Names of attributes without a namespace. */
const plainNames = new Map<string, AttributeName>();

function plainName(name: string): AttributeName {
  let known = plainNames.get(name);
  if (known === undefined) {
    known = { name, localName: name, prefix: null, namespaceURI: null, key: `\0${name}`, journal: 0, atom: 0 };
    if (plainNames.size < MAX_KNOWN_NAMES) plainNames.set(name, known);
  }
  return known;
}

function attributeName(name: string, localName: string, prefix: string | null, namespaceURI: string | null): AttributeName {
  return namespaceURI === null && name === localName ? plainName(name) :
    { name, localName, prefix, namespaceURI, key: attributeKey(namespaceURI, localName), journal: 0, atom: 0 };
}

const upperNamesKnown = new Map<string, string>();

function upperAscii(name: string): string {
  let upper = upperNamesKnown.get(name);
  if (upper === undefined) {
    upper = name.replace(/[a-z]/g, (letter) => letter.toUpperCase());
    if (upperNamesKnown.size < MAX_KNOWN_NAMES) upperNamesKnown.set(name, upper);
  }
  return upper;
}

function allocate(document: Document): number {
  const { allocator, journal } = documents.get(document)!;
  if (journal === null || allocator === null) return 0;
  let recycled = journal.takeRecycledNodeId();
  if (recycled === undefined && allocator.nextSlot > MANY_SLOTS && journal.nodes?.whenIdle !== undefined && journal.nodes.collected.length !== 0) {
    // Work without a pause would else take new slots for as long as it goes on.
    releaseCollected(journal.nodes, RELEASED_FOR_NEW);
    journal.flush();
    recycled = journal.takeRecycledNodeId();
  }
  if (recycled !== undefined) return recycled;
  if (allocator.nextSlot > MAX_SLOT) throw new RangeError("The document ran out of node slots");
  return allocator.nextSlot++;
}

export function journalFor(node: Node): Journal | null { return documents.get(ownerOf(node))!.journal; }

/** The journal for a change to a node, unless the engine does not know the node. */
function journalOf(node: Node): Journal | null {
  const { id, type } = nodeState(node);
  return id !== 0 || type === NodeType.Document ? journalFor(node) : null;
}

/** Elements that are only sent to the engine with the tree that they are in. No others may hold state that `recordSubtree` leaves out. */
const plainElements = new Set(`a abbr address article aside b bdi bdo blockquote br caption cite code col colgroup dd del dfn div dl dt em
  figcaption figure footer h1 h2 h3 h4 h5 h6 header hgroup hr i ins kbd li main mark nav ol p pre q s samp section small span strong
  sub sup table tbody td tfoot th thead time tr u ul var wbr`.split(/\s+/));

/**
 * The id of a plain node that script makes. It is unsent at first: the engine
 * hears of it when it goes into a tree that the engine knows, or when something
 * asks the engine about it. All nodes of a tree are sent or none is, so a tree
 * that only script reads, as when it saves a page as HTML, costs the engine nothing.
 */
function idForLater(owner: Document): number {
  return parsing || documents.get(owner)!.bindings === undefined ? allocate(owner) : 0;
}

/** Whether the nodes that are made come from the parser. Those go into a page at once, so they are sent as they are made. */
let parsing = false;

function asParsed<T>(make: () => T): T {
  const outer = parsing;
  parsing = true;
  try {
    return make();
  } finally {
    parsing = outer;
  }
}

/** Sends a node that is in no other, with all in it. */
function sendTree(root: Node): void {
  const owner = ownerOf(root);
  const { journal } = documents.get(owner)!;
  recordSubtree(journal!, () => allocate(owner), root, (node, id) => {
    const state = nodeState(node);
    state.id = id;
    rememberNode(journal, state, node);
  });
}

/** Sends the tree of a new child or of its parent when the engine knows only the other. */
function sendWith(parent: Node, child: Node): void {
  if ((nodeState(parent).id === 0) === (nodeState(child).id === 0)) return;
  if (nodeState(child).id === 0) sendTree(child);
  else nodeId(parent);
}

/**
 * Counts changes to anything a selector can match: children, attributes, text
 * and element state. A cached detached document is valid while it is unchanged.
 */
let matchVersion = 0;

export function nodeId(node: Node): number {
  const state = nodeState(node);
  if (state.id === 0) {
    const journal = journalFor(node);
    if (journal === null) return 0;
    if (state.type !== NodeType.Document) {
      let root = node;
      for (let above: Node | null | undefined = node; above; above = nodeState(above).parent) root = above;
      sendTree(root);
      return state.id;
    }
    // A packed document already has its ID. A standalone document enters the
    // journal only when it first becomes a mutation target.
    state.id = allocate(ownerOf(node));
    journal.record(Opcode.CreateNode, state.id, NodeType.Document, NO_STRING);
    rememberNode(journal, state, node);
  }
  return state.id;
}

function fail(name: string, message: string): never { throw new DOMException(message, name); }

function viewsOf(node: Node): Views {
  return nodeState(node).views ??= {
    childNodes: undefined, children: undefined, classList: undefined, style: undefined, dataset: undefined, attributes: undefined,
    childElements: undefined, unsyncedStyle: false,
  };
}

function withNamedProperties(node: Node, named: NamedProperty): Node {
  const proxy: Node = new Proxy(node, {
    get(target, key, receiver) {
      if (typeof key === "string" && !Reflect.has(target, key)) {
        const item = named(receiver as Node, key);
        if (item !== null && item !== undefined) return item;
      }
      return Reflect.get(target, key, receiver);
    },
    has(target, key) {
      return Reflect.has(target, key) || typeof key === "string" && named(proxy, key) != null;
    },
  });
  return proxy;
}

/** The element whose declarations a node sees. */
function namespaceScope(node: Node): Element | null {
  if (implementsNode(node, Element)) return node;
  if (implementsNode(node, Document)) return node.documentElement;
  return implementsNode(node, Attr) ? node.ownerElement : node.parentElement;
}

function locateNamespace(node: Node, prefix: string | null): string | null {
  for (let element = namespaceScope(node); element !== null; element = element.parentElement) {
    if (prefix === "xml") return XML_NAMESPACE;
    if (prefix === "xmlns") return XMLNS_NAMESPACE;
    if (element.namespaceURI !== null && element.prefix === prefix) return element.namespaceURI;
    const declared = prefix === null ? element.getAttributeNS(XMLNS_NAMESPACE, "xmlns") : element.getAttributeNS(XMLNS_NAMESPACE, prefix);
    if (declared !== null) return declared || null;
  }
  return null;
}

function equalNodes(one: Node, other: Node): boolean {
  if (one === other) return true;
  if (one.nodeType !== other.nodeType) return false;
  if (implementsNode(one, Element) && implementsNode(other, Element)) {
    if (one.localName !== other.localName || one.namespaceURI !== other.namespaceURI || one.prefix !== other.prefix ||
      one.attributes.length !== other.attributes.length) return false;
    for (const { namespaceURI, localName, value } of one.attributes) {
      if (other.getAttributeNS(namespaceURI, localName) !== value) return false;
    }
  } else if (implementsNode(one, Attr) && implementsNode(other, Attr)) {
    return one.namespaceURI === other.namespaceURI && one.localName === other.localName && one.value === other.value;
  } else if (implementsNode(one, DocumentType) && implementsNode(other, DocumentType)) {
    return one.name === other.name && one.publicId === other.publicId && one.systemId === other.systemId;
  } else if (one.nodeValue !== other.nodeValue) {
    return false;
  }
  const children = childrenOf(one), others = childrenOf(other);
  return children.length === others.length && children.every((child, index) => equalNodes(child, others[index]!));
}

/** The parent that a node of the engine has when it gets its object. */
let bornIn: Node | null = null;

export class Node extends EventTarget {
  static readonly ELEMENT_NODE = 1;
  static readonly ATTRIBUTE_NODE = 2;
  static readonly TEXT_NODE = 3;
  static readonly CDATA_SECTION_NODE = 4;
  static readonly ENTITY_REFERENCE_NODE = 5;
  static readonly ENTITY_NODE = 6;
  static readonly PROCESSING_INSTRUCTION_NODE = 7;
  static readonly COMMENT_NODE = 8;
  static readonly DOCUMENT_NODE = 9;
  static readonly DOCUMENT_TYPE_NODE = 10;
  static readonly DOCUMENT_FRAGMENT_NODE = 11;
  static readonly NOTATION_NODE = 12;
  static readonly DOCUMENT_POSITION_DISCONNECTED = 1;
  static readonly DOCUMENT_POSITION_PRECEDING = 2;
  static readonly DOCUMENT_POSITION_FOLLOWING = 4;
  static readonly DOCUMENT_POSITION_CONTAINS = 8;
  static readonly DOCUMENT_POSITION_CONTAINED_BY = 16;
  static readonly DOCUMENT_POSITION_IMPLEMENTATION_SPECIFIC = 32;

  protected constructor(id: number, type: number, owner: Document | null, value: string | null = null,
                        named?: NamedProperty) {
    super(nodeTarget);
    if (new.target === Node) throw new TypeError("Illegal Node constructor");
    // The proxy must be returned from super() so subclass private members
    // are installed on the same object that script and event dispatch see.
    const node: Node = named === undefined ? this : withNamedProperties(this, named);
    // V8 keeps the properties an object starts with inside it, and puts later ones in a second one.
    const state: NodeState = {
      id, type, name: undefined, owner, parent: bornIn, place: 0, reacts: false, value, interfaces: nodeInterfaces, noted: false, attributes: undefined,
      children: undefined, views: undefined, dormant: undefined,
    };
    nodes.set(node, state);
    if (owner !== null) rememberNode(documents.get(owner)!.journal, state, node);
    return node;
  }

  override [listenerFlagsChanged](flags: number): void {
    journalFor(this)?.record(Opcode.Listeners, nodeId(this), flags, 0);
  }

  override [defaultPassive](): boolean {
    return implementsNode(this, Document) || implementsNode(this, Element) && this.ownerDocument.body === this;
  }

  override [eventParent](event: Event, _origin: EventTarget): EventTarget | null {
    if (implementsNode(this, Document)) return event.type === "load" ? null : this.defaultView;
    return nodeState(this).assignedSlot ?? this.parentNode;
  }

  get nodeType(): number { return nodeState(this).type; }

  // Subclasses override nodeName, but scripts may call this getter from
  // Node.prototype on any node, so it answers for every kind.
  get nodeName(): string {
    switch (this.nodeType) {
      case ELEMENT: return (this as Node as Element).tagName;
      case ATTRIBUTE: return (this as Node as Attr).name;
      case TEXT: return "#text";
      case NodeType.Comment: return "#comment";
      case NodeType.Document: return "#document";
      case NodeType.DocumentType: return (this as Node as DocumentType).name;
      case NodeType.DocumentFragment: return "#document-fragment";
      default: throw new TypeError("Unknown node kind");
    }
  }

  get ownerDocument(): Document | null { return nodeState(this).owner; }
  get parentNode(): Node | null { return nodeState(this).parent; }
  isEqualNode(other: Node | null): boolean {
    if (other !== null && !implementsNode(other, Node)) throw new TypeError("Expected a Node");
    return other !== null && equalNodes(this, other);
  }

  lookupNamespaceURI(prefix: string | null): string | null { return locateNamespace(this, prefix === null || prefix === "" ? null : String(prefix)); }
  lookupPrefix(namespace: string | null): string | null {
    if (namespace === null || namespace === "") return null;
    for (let element = namespaceScope(this); element !== null; element = element.parentElement) {
      if (element.namespaceURI === namespace && element.prefix !== null) return element.prefix;
      const declared = [...element.attributes].find(({ prefix, value }) => prefix === "xmlns" && value === namespace);
      if (declared !== undefined) return declared.localName;
    }
    return null;
  }
  isDefaultNamespace(namespace: string | null): boolean {
    return locateNamespace(this, null) === (namespace === "" || namespace === null ? null : String(namespace));
  }
  get parentElement(): Element | null { return implementsNode(this.parentNode, Element) ? this.parentNode : null; }
  get firstChild(): Node | null { return firstOf(this); }
  get lastChild(): Node | null { return lastOf(this); }
  get nextSibling(): Node | null { return sibling(this, 1); }
  get previousSibling(): Node | null { return sibling(this, -1); }
  get baseURI(): string {
    const doc = ownerOf(this), state = documents.get(doc)!;
    const fallback = state.fallbackBase ?? doc.URL;
    if (state.baseElements) {
      for (const node of knownDescendants(doc)) {
        if (implementsNode(node, HTMLElement) && node.localName === "base" && node.hasAttribute("href"))
          return frameURL(node.getAttribute("href")!, fallback)?.href ?? fallback;
      }
    }
    return fallback;
  }
  get isConnected(): boolean { return nodeState(shadowIncludingRoot(this)).type === NodeType.Document; }

  get childNodes(): NodeList<Node> {
    return viewsOf(this).childNodes ??= new NodeList(() => childrenOf(this));
  }

  hasChildNodes(): boolean { return this.firstChild !== null; }

  getRootNode(options?: { composed?: boolean } | null): Node {
    return options?.composed ? shadowIncludingRoot(this) : rootOf(this);
  }

  contains(other: Node | null): boolean {
    if (other == null) return false;
    if (!nodes.has(other)) throw new TypeError("Expected a Node");
    for (let node: Node | null = other; node !== null; node = node.parentNode) {
      if (node === this) return true;
    }
    return false;
  }

  isSameNode(other: Node | null): boolean { return this === other; }

  compareDocumentPosition(other: Node): number {
    expectNode(other);
    if (other === this) return 0;
    const path = (node: Node): Node[] => {
      const result: Node[] = [];
      for (let current: Node | null = node; current !== null; current = current.parentNode) result.push(current);
      return result.reverse();
    };
    const first = path(this);
    const second = path(other);
    if (first[0] !== second[0]) {
      return Node.DOCUMENT_POSITION_DISCONNECTED | Node.DOCUMENT_POSITION_IMPLEMENTATION_SPECIFIC |
        (comparisonOrder(first[0]) < comparisonOrder(second[0]) ?
          Node.DOCUMENT_POSITION_FOLLOWING : Node.DOCUMENT_POSITION_PRECEDING);
    }
    let shared = 1;
    while (first[shared] !== undefined && first[shared] === second[shared]) shared++;
    if (shared === first.length) return Node.DOCUMENT_POSITION_FOLLOWING | Node.DOCUMENT_POSITION_CONTAINED_BY;
    if (shared === second.length) return Node.DOCUMENT_POSITION_PRECEDING | Node.DOCUMENT_POSITION_CONTAINS;
    return childIndex(first[shared]) < childIndex(second[shared]) ?
      Node.DOCUMENT_POSITION_FOLLOWING : Node.DOCUMENT_POSITION_PRECEDING;
  }

  get nodeValue(): string | null { return nodeState(this).value; }
  set nodeValue(value: string | null) {
    const state = nodeState(this);
    if (state.value !== null) replaceCharacterData(this, 0, state.value.length, value == null ? "" : String(value));
  }

  get textContent(): string | null {
    if (this.nodeType === NodeType.Document || this.nodeType === NodeType.DocumentType || this.nodeValue !== null) {
      return this.nodeValue;
    }
    const text: string[] = [];
    for (const node of descendants(this)) if (implementsNode(node, Text)) text.push(node.data);
    return text.join("");
  }

  set textContent(value: string | null) {
    if (this.nodeValue !== null) this.nodeValue = value;
    else if (implementsNode(this, Element) || implementsNode(this, DocumentFragment)) {
      const text = value == null ? "" : String(value);
      const state = nodeState(this);
      const children = childList(this, state);
      if (text !== "" && state.type === ELEMENT && !state.reacts && (children === undefined || children.length < 2)) {
        const added = new Text(text, ownerOf(this));
        if (!children?.length ? insertNew(this, added, null) : replaceWithNew(this, added, children[0])) return;
        this.replaceChildren(added);
        return;
      }
      this.replaceChildren(...(text === "" ? [] : [text]));
    }
  }

  appendChild<T extends Node>(child: T): T { return this.insertBefore(child, null); }

  insertBefore<T extends Node>(child: T, before: Node | null): T {
    if (arguments.length < 2) throw new TypeError("insertBefore requires a child and reference");
    before ??= null;
    if (!insertNew(this, child, before) && !insertFragment(this, child, before)) mutate(this, [child], before);
    return child;
  }

  removeChild<T extends Node>(child: T): T {
    expectNode(child);
    if (child.parentNode !== this) fail("NotFoundError", "The node to be removed is not a child of this node.");
    if (blurRemoved([child]) && child.parentNode !== this) fail("NotFoundError", "The node to be removed is no longer a child of this node.");
    unlink(this, child);
    return child;
  }

  replaceChild<T extends Node>(child: Node, oldChild: T): T {
    expectNode(oldChild);
    if (oldChild.parentNode !== this) fail("NotFoundError", "The node to be removed is not a child of this node.");
    if (!replaceWithNew(this, child, oldChild)) mutate(this, [child], oldChild, [oldChild]);
    return oldChild;
  }

  normalize(): void {
    for (let child = this.firstChild; child !== null;) {
      if (!implementsNode(child, Text)) {
        child.normalize();
        child = child.nextSibling;
        continue;
      }
      if (child.length === 0) {
        const next = child.nextSibling;
        this.removeChild(child);
        child = next;
        continue;
      }
      const merged: Text[] = [];
      for (let next = child.nextSibling; implementsNode(next, Text); next = next.nextSibling) merged.push(next);
      if (merged.length !== 0) {
        let length = child.length;
        replaceCharacterData(child, length, 0, merged.map(text => text.data).join(""));
        const index = childrenOf(this).indexOf(child);
        for (const [position, text] of merged.entries()) {
          rangesMergeText(child, text, length, this, index + 1 + position);
          length += text.length;
        }
        for (const text of merged) this.removeChild(text);
      }
      child = child.nextSibling;
    }
  }

  cloneNode(deep = false): Node {
    if (implementsNode(this, ShadowRoot)) fail("NotSupportedError", "A shadow root cannot be cloned");
    if (implementsNode(this, Attr)) return cloneNodeInto(this, this.ownerDocument, false);
    return cloneNodeInto(this, ownerOf(this), Boolean(deep), !inTemplateContents(this));
  }
}

for (const key of Object.keys(Node).filter((name) => name.endsWith("_NODE") || name.startsWith("DOCUMENT_POSITION_"))) {
  Object.defineProperty(Node.prototype, key, { value: Node[key as keyof typeof Node], enumerable: true });
}

const comparisonIds = new WeakMap<Node, number>();
let nextComparisonId = 0;

function comparisonOrder(node: Node): number {
  let id = comparisonIds.get(node);
  if (id === undefined) {
    id = nextComparisonId++;
    comparisonIds.set(node, id);
  }
  return id;
}

export function expectNode(value: unknown): asserts value is Node {
  if (!nodes.has(value)) throw new TypeError("Expected a Node");
}

function sibling(node: Node, direction: number): Node | null {
  const { parent } = nodeState(node);
  if (parent === null) return null;
  const place = childIndex(node) + direction;
  const next = childrenOf(parent)[place];
  if (next === undefined) return null;
  // A walk along the siblings then asks for the next one.
  nodeState(next).place = place;
  return next;
}

export function* descendants(parent: Node, children = childrenOf): IterableIterator<Node> {
  const roots = children(parent);
  if (roots.length === 0) return;
  const pending = roots.slice().reverse();
  while (pending.length !== 0) {
    const node = pending.pop()!;
    yield node;
    const below = children(node);
    for (let index = below.length - 1; index >= 0; index--) pending.push(below[index]);
  }
}

/** The descendants without plain ones that have no object yet, to look for elements that do more than exist. */
export function knownDescendants(parent: Node): IterableIterator<Node> { return descendants(parent, knownChildren); }

/**
 * Shadow-including descendants in shadow-including tree order: a host's shadow root and its tree come before its children.
 * It leaves out what `knownDescendants` does, but for those who ask for all.
 */
export function* shadowIncludingDescendants(parent: Node, children = knownChildren): IterableIterator<Node> {
  const pending: Node[] = [];
  const push = (node: Node) => {
    const below = children(node);
    for (let index = below.length - 1; index >= 0; index--) pending.push(below[index]);
    const shadow = nodeState(node).shadow;
    if (shadow !== undefined) pending.push(shadow);
  };
  push(parent);
  while (pending.length !== 0) {
    const node = pending.pop()!;
    yield node;
    push(node);
  }
}

export function rootOf(node: Node): Node {
  let root = node;
  for (let parent = nodeState(root).parent; parent !== null; parent = nodeState(root).parent) root = parent;
  return root;
}

/** The host of a shadow root, or null for any other node. */
export function shadowHostOf(node: Node): Element | null {
  return nodeState(node).host ?? null;
}

/** The shadow root an element hosts, whatever its mode. */
export function shadowRootOf(element: Node): ShadowRoot | null {
  return nodeState(element).shadow ?? null;
}

export function shadowIncludingRoot(node: Node): Node {
  let root = rootOf(node);
  for (let host = nodeState(root).host; host !== undefined; host = nodeState(root).host) root = rootOf(host);
  return root;
}

/** The parent, or the host of a shadow root. */
function composedParent(node: Node): Node | null {
  return nodeState(node).parent ?? nodeState(node).host ?? null;
}

export function shadowIncludingContains(ancestor: Node, node: Node): boolean {
  for (let current: Node | null = node; current !== null; current = composedParent(current)) {
    if (current === ancestor) return true;
  }
  return false;
}

/** The parent in the flat tree: a slotted node's slot, a shadow root's host, or the parent. */
export function flatTreeParent(node: Node): Node | null {
  const state = nodeState(node);
  return state.assignedSlot ?? state.parent ?? state.host ?? null;
}

/** Whether `ancestor` is a flat tree inclusive ancestor of `node`. */
export function flatTreeContains(ancestor: Node, node: Node): boolean {
  for (let current: Node | null = node; current !== null; current = flatTreeParent(current)) {
    if (current === ancestor) return true;
  }
  return false;
}

/** A mixin of Document, DocumentFragment and Element, whose prototypes get its members by `mixParentNode`. */
abstract class ParentNode extends Node {
  get children(): HTMLCollection<Element> {
    return viewsOf(this).children ??= new HTMLCollection(() => childElements(this));
  }

  get childElementCount(): number { return this.children.length; }
  get firstElementChild(): Element | null { return this.children.item(0); }
  get lastElementChild(): Element | null { return this.children.item(this.children.length - 1); }

  append(...nodes: (Node | string)[]): void {
    const added = convertNodes(this, nodes);
    if (added.length === 1 && (insertNew(this, added[0], null) || insertFragment(this, added[0], null))) return;
    mutate(this, added, null);
  }
  prepend(...nodes: (Node | string)[]): void { mutate(this, convertNodes(this, nodes), this.firstChild); }
  replaceChildren(...nodes: (Node | string)[]): void {
    const added = convertNodes(this, nodes);
    const blurred = blurRemoved(childrenOf(this));
    mutate(this, added, null, childrenOf(this).slice(), blurred);
  }
}

/** Libraries look for the members on the interfaces that have them, and patch them there. */
function mixParentNode(): void {
  const { constructor: _, ...members } = Object.getOwnPropertyDescriptors(ParentNode.prototype);
  for (const { prototype } of [Document, DocumentFragment, Element]) Object.defineProperties(prototype, members);
}

const collections = new WeakMap<Node, Map<string, HTMLCollection<Element>>>();

/** The elements below a node that a filter takes. `names` are the only ones that it takes, if it says. */
function collection(node: Node, key: string, filter: (element: Element) => boolean, names?: readonly string[]): HTMLCollection<Element> {
  let cache = collections.get(node);
  if (cache === undefined) collections.set(node, cache = new Map());
  let list = cache.get(key);
  if (list === undefined) {
    const mayBeUnbuilt = () => names === undefined || names.some(name => name === "*" || deferredNames.tags.has(name));
    list = new HTMLCollection(() => [...mayBeUnbuilt() ? descendants(node) : knownDescendants(node)].filter(
      (child): child is Element => implementsNode(child, Element) && filter(child),
    ));
    cache.set(key, list);
  }
  return list;
}

function byTag(node: Node, name: string): HTMLCollection<Element> {
  const lower = lowerAscii(name);
  return collection(node, "tag:" + name, child => {
    const { localName, prefix, namespaceURI } = nameOf(child);
    const qualified = prefix === null ? localName : prefix + ":" + localName;
    return name === "*" || qualified === (namespaceURI === HTML_NAMESPACE && documents.get(ownerOf(node))!.html ? lower : name);
  }, [name, lower]);
}

function byTagNS(node: Node, namespace: string | null, name: string): HTMLCollection<Element> {
  const ns = namespace == null || namespace === "" ? null : String(namespace);
  return collection(node, "ns:" + JSON.stringify([ns, name]), child =>
    (ns === "*" || child.namespaceURI === ns) && (name === "*" || child.localName === name), [name]);
}

function byClass(node: Node, names: string): HTMLCollection<Element> {
  const split = (value: string) => value.split(/[\t\n\f\r ]+/).filter(Boolean);
  const classes = split(names);
  return collection(node, "class:" + names, child => {
    const quirks = documents.get(ownerOf(node))!.quirks === 2;
    const normal = (value: string) => quirks ? lowerAscii(value) : value;
    const available = new Set(split(child.getAttributeNS(null, "class") ?? "").map(normal));
    return classes.length !== 0 && classes.every(name => available.has(normal(name)));
  });
}

/**
 * DOM's "convert nodes into a node". Several nodes go into a fragment first,
 * which only shows if one of them leaves a parent.
 */
function convertNodes(context: Node, values: (Node | string)[]): Node[] {
  const document = ownerOf(context);
  const converted = values.map((value) => nodes.has(value) ? value as Node : document.createTextNode(String(value)));
  if (converted.length < 2 || converted.every(node => nodeState(node).parent === null)) return converted;
  const fragment = document.createDocumentFragment();
  mutate(fragment, converted, null);
  return [fragment];
}

function neighborElement(node: Node, direction: number): Element | null {
  for (let candidate = sibling(node, direction); candidate !== null; candidate = sibling(candidate, direction)) {
    if (implementsNode(candidate, Element)) return candidate;
  }
  return null;
}

function relativeInsert(node: Node, values: (Node | string)[], position: "before" | "after" | "replace"): void {
  const parent = node.parentNode;
  if (parent === null) return;
  // Converting can move the node and its neighbours.
  const step = position === "before" ? -1 : 1;
  let beside = sibling(node, step);
  while (beside !== null && values.includes(beside)) beside = sibling(beside, step);
  const incoming = convertNodes(node, values);
  if (position === "replace" && node.parentNode === parent) return mutate(parent, incoming, node, [node]);
  const before = position !== "before" ? beside : beside === null ? parent.firstChild : beside.nextSibling;
  if (incoming.length !== 1 || !insertNew(parent, incoming[0], before)) mutate(parent, incoming, before);
}

export abstract class CharacterData extends Node {
  get data(): string { return this.nodeValue!; }
  set data(value: string) { this.nodeValue = value === null ? "" : String(value); }
  get length(): number { return this.data.length; }
  get nextElementSibling(): Element | null { return neighborElement(this, 1); }
  get previousElementSibling(): Element | null { return neighborElement(this, -1); }
  before(...nodes: (Node | string)[]): void { relativeInsert(this, nodes, "before"); }
  after(...nodes: (Node | string)[]): void { relativeInsert(this, nodes, "after"); }
  replaceWith(...nodes: (Node | string)[]): void { relativeInsert(this, nodes, "replace"); }
  remove(): void { this.parentNode?.removeChild(this); }

  appendData(data: string): void {
    if (arguments.length < 1) throw new TypeError("appendData requires data");
    replaceCharacterData(this, this.length, 0, String(data));
  }

  substringData(offset: number, count: number): string {
    if (arguments.length < 2) throw new TypeError("substringData requires offset and count");
    offset >>>= 0;
    count >>>= 0;
    if (offset > this.length) fail("IndexSizeError", "Offset exceeds the data length");
    return this.data.slice(offset, offset + count);
  }

  insertData(offset: number, data: string): void {
    if (arguments.length < 2) throw new TypeError("insertData requires offset and data");
    this.replaceData(offset, 0, data);
  }

  deleteData(offset: number, count: number): void {
    if (arguments.length < 2) throw new TypeError("deleteData requires offset and count");
    this.replaceData(offset, count, "");
  }

  replaceData(offset: number, count: number, data: string): void {
    if (arguments.length < 3) throw new TypeError("replaceData requires offset, count and data");
    offset >>>= 0;
    count >>>= 0;
    data = String(data);
    if (offset > this.length) fail("IndexSizeError", "Offset exceeds the data length");
    replaceCharacterData(this, offset, Math.min(count, this.length - offset), data);
  }
}

function replaceCharacterData(node: Node, offset: number, count: number, data: string): void {
  const state = nodeState(node);
  const oldValue = state.value!;
  state.value = oldValue.slice(0, offset) + data + oldValue.slice(offset + count);
  matchVersion++;
  journalOf(node)?.record(Opcode.SetText, nodeId(node), state.value, 0);
  if (implementsNode(node, Text) && implementsNode(node.parentNode, HTMLStyleElement)) syncStyleText(node.parentNode, true);
  queueMutation(node, { type: "characterData", oldValue });
  rangesReplaceData(node, offset, count, data.length);
}

export class Text extends CharacterData {
  constructor(data = "", owner = defaultDocument(), id?: number) {
    const value = String(data);
    const slot = id ?? idForLater(owner);
    super(slot, TEXT, owner, value);
    if (id === undefined && slot !== 0) documents.get(owner)!.journal?.record(Opcode.CreateText, slot, value, 0);
  }

  splitText(offset: number): Text {
    if (arguments.length === 0) throw new TypeError("splitText requires offset");
    offset >>>= 0;
    const length = this.length;
    if (offset > length) fail("IndexSizeError", "Offset exceeds the data length");
    const split = ownerOf(this).createTextNode(this.data.slice(offset));
    const parent = this.parentNode;
    if (parent !== null) {
      parent.insertBefore(split, this.nextSibling);
      rangesSplitText(this, split, offset, parent, childIndex(this));
    }
    replaceCharacterData(this, offset, length - offset, "");
    return split;
  }

  get assignedSlot(): HTMLSlotElement | null { return findSlot(this, true); }

  get wholeText(): string {
    let first: Text = this;
    while (implementsNode(first.previousSibling, Text)) first = first.previousSibling;
    let value = "";
    for (let node: Node | null = first; implementsNode(node, Text); node = node.nextSibling) value += node.data;
    return value;
  }
}

export class Comment extends CharacterData {
  constructor(data = "", owner = defaultDocument(), id?: number) {
    const value = String(data);
    const slot = id ?? allocate(owner);
    super(slot, NodeType.Comment, owner, value);
    if (id === undefined) documents.get(owner)!.journal?.record(Opcode.CreateNode, slot, NodeType.Comment, value);
  }
}

export class DocumentType extends Node {
  readonly name: string;
  readonly publicId: string;
  readonly systemId: string;

  constructor(id: number, owner: Document, name: string, publicId = "", systemId = "") {
    super(id, NodeType.DocumentType, owner);
    this.name = name;
    this.publicId = publicId;
    this.systemId = systemId;
  }

  override get nodeName(): string { return this.name; }
  remove(): void { this.parentNode?.removeChild(this); }
}

export function byId(parent: Node, id: string): Element | null {
  if (id === "") return null;
  // Every id that an element ever had is in there.
  if (!elementNames.has(id)) return null;
  const deferred = deferredNames.ids.has(id);
  if (deferred && implementsNode(parent, Document) && documents.get(parent)!.bindings !== undefined && !id.includes("\0")) {
    const quoted = id.replace(/["\\\n\r\f]/g, char => `\\${char.charCodeAt(0).toString(16)} `);
    return lookupElement(parent, select(parent, `[id="${quoted}"]`, "first") as number | null);
  }
  for (const node of deferred ? descendants(parent) : knownDescendants(parent)) {
    if (implementsNode(node, Element) && node.getAttributeNS(null, "id") === id) return node;
  }
  return null;
}

export class DocumentFragment extends ParentNode {
  constructor(owner = defaultDocument(), id?: number, templateId = NO_STRING) {
    const slot = id ?? (templateId === NO_STRING ? idForLater(owner) : allocate(owner));
    super(slot, NodeType.DocumentFragment, owner);
    if (id === undefined) journalOf(this)?.record(Opcode.CreateNode, slot, NodeType.DocumentFragment, templateId);
  }

  getElementById(id: string): Element | null { return byId(this, String(id)); }
}

type ShadowRootMode = "open" | "closed";
type SlotAssignmentMode = "named" | "manual";
type ShadowRootInit = {
  mode: ShadowRootMode; delegatesFocus: boolean; slotAssignment: SlotAssignmentMode; clonable: boolean; serializable: boolean;
};
type ShadowRootState = ShadowRootInit & {
  host: Element;
  declarative: boolean;
  slotNameOf?: (child: Node) => string;
  /** The shadow tree's slots in tree order, until a slot is inserted or removed. */
  slots?: HTMLSlotElement[];
  adopted: AdoptedSheets;
  styleSheets?: StyleSheetList;
};
const shadowStates = shared("document.shadowStates", () => new WeakMap<ShadowRoot, ShadowRootState>());
const shadowToken = Symbol("ShadowRoot constructor");

function shadowState(root: ShadowRoot): ShadowRootState { return shadowStates.get(root)!; }

/** A shadow tree's root: a document fragment that its host renders. */
export class ShadowRoot extends DocumentFragment {
  constructor(token: symbol, host: Element, init: ShadowRootInit) {
    if (token !== shadowToken) throw new TypeError("Illegal constructor");
    const owner = host.ownerDocument;
    // The host goes first, without this root.
    nodeId(host);
    const id = allocate(owner);
    super(owner, id);
    const state = nodeState(this);
    const tracker = documents.get(owner)!.journal?.nodes;
    if (tracker !== undefined) wake(tracker, nodeState(host), host);
    // A shadow root and its host are released together.
    state.host = host;
    nodeState(host).shadow = this;
    matchVersion++;
    // The engine creates the root and links it to its host in one record.
    journalFor(this)?.record(Opcode.AttachShadow, id, nodeId(host), 0);
    shadowStates.set(this, { ...init, host, declarative: false, adopted: adoptedSheets(this) });
  }

  get host(): Element { return shadowState(this).host; }
  get mode(): ShadowRootMode { return shadowState(this).mode; }
  get delegatesFocus(): boolean { return shadowState(this).delegatesFocus; }
  get slotAssignment(): SlotAssignmentMode { return shadowState(this).slotAssignment; }
  get clonable(): boolean { return shadowState(this).clonable; }
  get serializable(): boolean { return shadowState(this).serializable; }

  override [eventParent](event: Event, origin: EventTarget): EventTarget | null {
    // A non-composed event stops at the root of the tree it started in.
    if (!event.composed && implementsNode(origin, Node) && rootOf(origin) === this) return null;
    return shadowState(this).host;
  }

  get innerHTML(): string {
    return documents.get(ownerOf(this))!.html ? htmlChildren(this) : serializeXMLChildren(this);
  }
  set innerHTML(value: string) {
    const html = value == null ? "" : String(value);
    if (html === "") this.replaceChildren();
    else replaceParsedChildren(this, parseMarkup(this.host, html));
  }

  getHTML(options?: GetHTMLOptions | null): string { return htmlWithShadowRoots(this, options); }

  get activeElement(): Element | null {
    const active = documents.get(ownerOf(this))!.active;
    if (active === null) return null;
    const candidate = retarget(active, this) as Element;
    return rootOf(candidate) === this ? candidate : null;
  }

  get styleSheets(): StyleSheetList {
    const state = shadowState(this);
    return state.styleSheets ??= styleSheetList(() => {
      const list: CSSStyleSheet[] = [];
      for (const node of knownDescendants(this)) if (isSheetOwner(node) && node.sheet !== null) list.push(node.sheet);
      return list;
    });
  }

  get adoptedStyleSheets(): CSSStyleSheet[] { return shadowState(this).adopted.array; }
  set adoptedStyleSheets(value: Iterable<CSSStyleSheet>) { shadowState(this).adopted.replace(value); }

  getSelection(): Selection | null {
    const document = ownerOf(this);
    return documents.get(document)!.view === null ? null : scopedSelection(document, this);
  }
}
Object.defineProperty(ShadowRoot.prototype, Symbol.toStringTag, { value: "ShadowRoot", configurable: true });

const validShadowHosts = new Set("article aside blockquote body div footer h1 h2 h3 h4 h5 h6 header main nav p section span".split(" "));

function enumValue<T extends string>(value: unknown, allowed: readonly T[], name: string): T {
  const text = String(value);
  if (!(allowed as readonly string[]).includes(text)) {
    throw new TypeError(`The provided value '${text}' is not a valid enum value of type ${name}.`);
  }
  return text as T;
}

/** DOM's "attach a shadow root". */
function attachShadowRoot(element: Element, init: ShadowRootInit): ShadowRoot {
  if (element.namespaceURI !== HTML_NAMESPACE) fail("NotSupportedError", "This element does not support attachShadow");
  const name = element.localName;
  const custom = isValidCustomElementName(name);
  if (!custom && !validShadowHosts.has(name)) fail("NotSupportedError", "This element does not support attachShadow");
  if (custom && lookupDefinition(element.ownerDocument, HTML_NAMESPACE, name)?.disableShadow) {
    fail("NotSupportedError", "This custom element disables shadow roots");
  }
  const existing = nodeState(element).shadow;
  if (existing !== undefined) {
    const state = shadowState(existing);
    if (!state.declarative || state.mode !== init.mode) fail("NotSupportedError", "This element already hosts a shadow root");
    existing.replaceChildren();
    state.declarative = false;
    return existing;
  }
  made.shadows = true;
  return new ShadowRoot(shadowToken, element, init);
}

/**
 * A shadow root for the parts of a form control, which script cannot reach.
 * `slotNameOf` gives the slot of a child that has no say in it.
 */
export function controlShadow(element: Element, slotNameOf?: (child: Node) => string): ShadowRoot {
  const root = new ShadowRoot(shadowToken, element, { mode: "closed", delegatesFocus: false, slotAssignment: "named", clonable: false, serializable: false });
  shadowState(root).slotNameOf = slotNameOf;
  return root;
}
/** Puts the children in the slots that are theirs now, after the slots or their names changed. */
export { assignSlottablesForTree as assignSlots };

/**
 * A shadow tree over the page for a control that shows none of its children. Its
 * host is at the end of the page for the engine alone, so no script and no
 * selector finds it. Focus, input and events take it for a part of `owner`.
 */
export function overlayShadow(owner: Element): { root: ShadowRoot; remove(): void } {
  const { ownerDocument: document } = owner;
  const { journal } = documents.get(document)!;
  const host = document.createElement("vellium-overlay");
  const root = controlShadow(host);
  const state = nodeState(host);
  state.host = owner;
  const page = nodeId(document.documentElement!);
  engineAttribute(host, "style", "display: contents !important");
  journal?.record(Opcode.Insert, page, state.id, 0);
  return {
    root,
    remove() {
      state.host = undefined;
      if (journal === null || documents.get(document)!.journal !== journal) return;
      journal.record(Opcode.Remove, page, state.id, 0);
      if (journal.nodes !== undefined) noteRoot(journal.nodes, state, host);
    },
  };
}

type GetHTMLOptions = { serializableShadowRoots?: boolean; shadowRoots?: readonly ShadowRoot[] };

/** HTML's fragment serialization with shadow roots, as getHTML() gives it. */
function htmlWithShadowRoots(node: Element | ShadowRoot, options?: GetHTMLOptions | null): string {
  const serializable = Boolean(options?.serializableShadowRoots);
  const roots = options?.shadowRoots === undefined ? [] : [...options.shadowRoots];
  const include = (root: ShadowRoot) => serializable && root.serializable || roots.includes(root);
  const children = (parent: Node): string => {
    let html = "";
    const shadow = nodeState(parent).shadow;
    if (shadow !== undefined && include(shadow)) {
      html += `<template shadowrootmode="${shadow.mode}"` + (shadow.delegatesFocus ? ` shadowrootdelegatesfocus=""` : "") +
        (shadow.serializable ? ` shadowrootserializable=""` : "") + (shadow.clonable ? ` shadowrootclonable=""` : "") +
        ">" + children(shadow) + "</template>";
    }
    const content = implementsNode(parent, TemplateElement) ? parent.content ?? parent : parent;
    for (const child of childrenOf(content)) {
      if (!implementsNode(child, Element)) {
        html += serializeHTML(child);
        continue;
      }
      const name = child.prefix === null ? child.localName : child.prefix + ":" + child.localName;
      html += htmlStartTag(child);
      if (child.namespaceURI === HTML_NAMESPACE && voidElements.has(child.localName)) continue;
      html += children(child) + "</" + name + ">";
    }
    return html;
  };
  return children(node);
}

function validateLocalName(name: string, element: boolean): string {
  if (name === "" || (element ? /[\0\t\n\f\r <>/]/ : /[\0\t\n\f\r />=]/).test(name)) {
    fail("InvalidCharacterError", "Invalid DOM name");
  }
  return name;
}

function qualifiedName(namespace: string | null, qualified: string): { prefix: string | null; localName: string } {
  if (qualified !== "xmlns" && /^[A-Za-z_][\w.-]*$/.test(qualified) && namespace !== XMLNS_NAMESPACE) {
    return { prefix: null, localName: qualified };
  }
  const qname = /^[\p{L}_][\p{L}\p{N}\p{M}_\-.\u00b7]*(?::[\p{L}_][\p{L}\p{N}\p{M}_\-.\u00b7]*)?$/u;
  if (!qname.test(qualified)) fail("InvalidCharacterError", "Invalid qualified name");
  const split = qualified.indexOf(":");
  const prefix = split === -1 ? null : qualified.slice(0, split);
  const localName = qualified.slice(split + 1);
  if ((prefix !== null && namespace === null) || (prefix === "xml" && namespace !== XML_NAMESPACE) ||
      ((qualified === "xmlns" || prefix === "xmlns") !== (namespace === XMLNS_NAMESPACE))) {
    fail("NamespaceError", "The qualified name does not match the namespace");
  }
  return { prefix, localName };
}


/** The style attribute as the CSSOM reads and writes it, without synchronizing it. */
class ElementStyle implements InlineStyle {
  readonly #element: Element;

  constructor(element: Element) { this.#element = element; }

  read(): string | null { return nodeState(this.#element).attributes?.get(STYLE_KEY)?.value ?? null; }

  specified(name: string, value: string): string | null {
    const host = documents.find(this.#element.ownerDocument)?.cssom;
    return host?.cssSpecifiedValue ? host.cssSpecifiedValue(name, value) : value;
  }

  commit(text: string, changes: StyleChanges): void {
    const element = this.#element;
    const oldValue = this.read();
    storeAttribute(element, new Attribute(STYLE, text));
    if (oldValue === null) viewsOf(element).unsyncedStyle = true;
    const journal = journalOf(element);
    if (journal !== null) {
      // Without a change to a property, only selectors see the new text.
      if (changes.length === 0 && text !== oldValue) journal.record(Opcode.SetAttr, nodeId(element), journal.intern(AtomKind.Attribute, "style"), text);
      for (const [name, declaration] of changes) {
        const property = journal.intern(AtomKind.CssProperty, name);
        journal.record(Opcode.SetStyle, nodeId(element), property, declaration.value, declaration.important ? STYLE_IMPORTANT : 0);
      }
    }
    queueMutation(element, { type: "attributes", name: "style", namespace: null, oldValue });
    customElementAttributeChanged(element, "style", oldValue, text, null);
  }
}

/** HTML elements that `treeChanged` has something to do for. */
const reactingElements = new Set(["input", "style", "link", "script", "iframe"]);

/** What builds the shadow tree of an element that has parts of its own, or brings it up to date, once it is in the page. */
const partBuilders = new Map<string, (element: HTMLElement) => void>();
export function buildParts(localName: string, build: (element: HTMLElement) => void): void {
  partBuilders.set(localName, build);
  reactingElements.add(localName);
}
/** What an element of a name does when it gets a parent, in the page or not. */
const insertionSteps = new Map<string, (element: HTMLElement) => void>();
export function whenInserted(localName: string, run: (element: HTMLElement) => void): void {
  insertionSteps.set(localName, run);
  reactingElements.add(localName);
}
function syncParts(node: Node): void {
  if (!implementsNode(node, HTMLElement)) return;
  insertionSteps.get(node.localName)?.(node);
  if (node.isConnected) partBuilders.get(node.localName)?.(node);
}

function illegalInvocation(): never { throw new TypeError("Illegal invocation"); }

function nameOf(element: Element): ElementName {
  return nodeState(element).name ?? illegalInvocation();
}

/** An SVG element has another `className`, so its list writes the attribute. */
const writeClasses = ceWrap(function (this: Element, value: string) { reflectAttribute(this, "class", value); });

export class Element extends ParentNode {
  constructor(localName: string, namespace: string | null, id: number, owner: Document, prefix: string | null = null,
              named?: NamedProperty) {
    super(id, ELEMENT, owner, null, named);
    if (!documents.has(owner)) throw new TypeError("Illegal Element constructor");
    nodeState(this).name = elementName(localName, namespace, prefix);
    if (namespace === HTML_NAMESPACE) {
      if (reactingElements.has(localName)) nodeState(this).reacts = true;
      else if (localName === "select") made.selects = true;
    }
  }

  get namespaceURI(): string | null { return nameOf(this).namespaceURI; }
  get prefix(): string | null { return nameOf(this).prefix; }
  get localName(): string { return nameOf(this).localName; }
  override get ownerDocument(): Document { return nodeState(this).owner!; }

  #html(): boolean { return this.namespaceURI === HTML_NAMESPACE && documents.get(this.ownerDocument)!.html; }
  #normalName(name: string): string {
    name = String(name);
    return this.#html() ? attributeNamesKnown.get(name)?.name ?? lowerAscii(name) : name;
  }

  override get nodeName(): string { return this.tagName; }
  get tagName(): string {
    const { localName, prefix, namespaceURI } = nameOf(this);
    const qualified = prefix === null ? localName : prefix + ":" + localName;
    return namespaceURI === HTML_NAMESPACE && documents.get(this.ownerDocument)!.html ? upperAscii(qualified) : qualified;
  }

  get nextElementSibling(): Element | null { return neighborElement(this, 1); }
  get previousElementSibling(): Element | null { return neighborElement(this, -1); }
  before(...nodes: (Node | string)[]): void { relativeInsert(this, nodes, "before"); }
  after(...nodes: (Node | string)[]): void { relativeInsert(this, nodes, "after"); }
  replaceWith(...nodes: (Node | string)[]): void { relativeInsert(this, nodes, "replace"); }
  remove(): void { this.parentNode?.removeChild(this); }
  getElementsByTagName(name: string): HTMLCollection<Element> { return byTag(this, String(name)); }
  getElementsByTagNameNS(namespace: string | null, name: string): HTMLCollection<Element> { return byTagNS(this, namespace, String(name)); }
  getElementsByClassName(names: string): HTMLCollection<Element> { return byClass(this, String(names)); }

  get innerHTML(): string { return documents.get(this.ownerDocument)!.html ? htmlChildren(this) : serializeXMLChildren(implementsNode(this, TemplateElement) ? this.content ?? this : this); }
  set innerHTML(value: string) {
    const target = implementsNode(this, TemplateElement) ? this.content ?? this : this;
    const html = value == null ? "" : String(value);
    if (html === "") {
      target.replaceChildren();
      return;
    }
    replaceParsedChildren(target, parseMarkup(this, html));
  }

  insertAdjacentElement(position: string, element: Element): Element | null {
    if (!implementsNode(element, Element)) throw new TypeError("Expected an Element");
    const target = adjacentPosition(this, position);
    if (target === null) return null;
    target.parent.insertBefore(element, target.before);
    return element;
  }

  insertAdjacentText(position: string, data: string): void {
    const target = adjacentPosition(this, position);
    if (target !== null) target.parent.insertBefore(this.ownerDocument.createTextNode(String(data)), target.before);
  }

  insertAdjacentHTML(position: string, html: string): void {
    const target = adjacentPosition(this, position);
    if (target === null || implementsNode(target.parent, Document)) {
      fail("NoModificationAllowedError", "The position has no element or fragment parent");
    }
    const document = this.ownerDocument;
    const parent = target.parent;
    const context = implementsNode(parent, Element) && parent !== document.documentElement ?
      parent : document.body ?? document.createElement("body");
    mutate(parent, parseMarkup(context, String(html)), target.before);
  }

  get outerHTML(): string { return documents.get(this.ownerDocument)!.html ? serializeHTML(this) : serializeXML(this); }
  set outerHTML(value: string) {
    const parent = this.parentNode;
    if (parent === null) return;
    if (implementsNode(parent, Document)) fail("NoModificationAllowedError", "The element's parent is the document");
    const context = implementsNode(parent, Element) ? parent : this.ownerDocument.createElement("body");
    mutate(parent, parseMarkup(context, value == null ? "" : String(value)), this, [this]);
  }

  get id(): string { return this.getAttributeNS(null, "id") ?? ""; }
  set id(value: string) { reflectAttribute(this, "id", String(value)); }
  get className(): string { return this.getAttributeNS(null, "class") ?? ""; }
  set className(value: string) { reflectAttribute(this, "class", String(value)); }

  get classList(): DOMTokenList {
    return viewsOf(this).classList ??= new DOMTokenList({
      read: () => this.getAttributeNS(null, "class"), write: (value) => writeClasses.call(this, value),
    });
  }

  // [PutForwards=value]
  set classList(value: string) { this.classList.value = value; }

  get part(): DOMTokenList {
    return viewsOf(this).part ??= new DOMTokenList({
      read: () => this.getAttributeNS(null, "part"), write: value => this.setAttribute("part", value),
    });
  }
  set part(value: string) { this.part.value = value; }

  get dataset(): Record<string, string> {
    return viewsOf(this).dataset ??= dataset({
      names: () => [...this.attributes].filter(({ name, namespaceURI }) =>
        namespaceURI === null && name.startsWith("data-") && !/[A-Z]/.test(name)).map(({ name }) => name),
      read: name => {
        // Chromium goes through the whole list, which reads the style attribute too.
        syncStyle(this);
        return this.getAttributeNS(null, name);
      },
      write: (name, value) => this.setAttribute(name, value),
      remove: (name) => this.removeAttribute(name),
    });
  }

  get style(): CSSStyleDeclaration {
    return viewsOf(this).style ??= new CSSStyleDeclaration(new ElementStyle(this));
  }

  // [PutForwards=cssText]
  set style(value: string) { this.style.cssText = value; }

  get attributes(): NamedNodeMap {
    syncStyle(this);
    return viewsOf(this).attributes ??= new NamedNodeMap(namedNodeMapToken, this);
  }

  getAttributeNames(): string[] { return [...this.attributes].map(({ name }) => name); }
  hasAttributes(): boolean {
    syncStyle(this);
    return nodeState(this).attributes?.empty === false;
  }
  hasAttribute(name: string): boolean { return this.getAttribute(name) !== null; }
  hasAttributeNS(namespace: string | null, localName: string): boolean { return this.getAttributeNS(namespace, localName) !== null; }

  #namedAttribute(name: string): Attribute | undefined { return this.#normalAttribute(this.#normalName(name)); }

  #normalAttribute(name: string): Attribute | undefined {
    if (name === "style") syncStyle(this);
    return nodeState(this).attributes?.named(name);
  }

  getAttribute(qualifiedName: string): string | null { return this.#namedAttribute(qualifiedName)?.value ?? null; }
  getAttributeNS(namespace: string | null, localName: string): string | null {
    const key = attributeKey(namespace, localName);
    return attributesFor(this, key)?.get(key)?.value ?? null;
  }

  setAttribute(name: string, value: string): void {
    if (arguments.length < 2) throw new TypeError("setAttribute requires name and value");
    const plain = this.#html() ? htmlAttributeName(String(name)) : plainName(validateLocalName(String(name), false));
    const previous = this.#normalAttribute(plain.name);
    writeAttribute(this, new Attribute(previous?.of ?? plain, String(value)));
  }

  setAttributeNS(namespace: string | null, name: string, value: string): void {
    if (arguments.length < 3) throw new TypeError("setAttributeNS requires namespace, name and value");
    namespace = namespace == null || namespace === "" ? null : String(namespace);
    name = String(name);
    value = String(value);
    const { localName, prefix } = qualifiedName(namespace, name);
    const key = attributeKey(namespace, localName);
    const previous = attributesFor(this, key)?.get(key);
    writeAttribute(this, new Attribute(previous?.of ?? attributeName(name, localName, prefix, namespace), value));
  }

  removeAttribute(name: string): void {
    const attribute = this.#namedAttribute(name);
    if (attribute !== undefined) eraseAttribute(this, attribute);
  }

  removeAttributeNS(namespace: string | null, localName: string): void {
    const key = attributeKey(namespace, localName);
    const attribute = attributesFor(this, key)?.get(key);
    if (attribute !== undefined) eraseAttribute(this, attribute);
  }

  getAttributeNode(qualifiedName: string): Attr | null {
    const attribute = this.#namedAttribute(qualifiedName);
    return attribute === undefined ? null : attrNode(this, attribute);
  }

  getAttributeNodeNS(namespace: string | null, localName: string): Attr | null {
    namespace = namespace == null || namespace === "" ? null : String(namespace);
    const key = attributeKey(namespace, String(localName));
    const attribute = attributesFor(this, key)?.get(key);
    return attribute === undefined ? null : attrNode(this, attribute);
  }

  setAttributeNode(attr: Attr): Attr | null {
    if (!implementsNode(attr, Attr)) throw new TypeError("Expected an Attr");
    const state = attrStates.get(attr)!;
    if (state.element === this) return attr;
    if (state.element !== null) fail("InUseAttributeError", "The attribute is in use by another element");
    const attribute = state.detached;
    const { key } = attribute.of;
    const previous = nodeState(this).attributes?.get(key);
    const replaced = previous === undefined ? null : attrNode(this, previous);
    if (previous !== undefined) {
      detachAttr(this, key, previous);
      const journal = journalFor(this);
      if (journal !== null && previous.name !== attribute.name) {
        journal.record(Opcode.RemoveAttr, nodeId(this), attributeAtomFor(journal, previous), 0);
      }
    }
    writeAttribute(this, attribute);
    state.element = this;
    nodeState(attr).owner = this.ownerDocument;
    attrCache(this).set(key, attr);
    return replaced;
  }

  setAttributeNodeNS(attr: Attr): Attr | null { return this.setAttributeNode(attr); }

  removeAttributeNode(attr: Attr): Attr {
    if (!implementsNode(attr, Attr)) throw new TypeError("Expected an Attr");
    const state = attrStates.get(attr)!;
    const attribute = state.element === this ? nodeState(this).attributes?.get(state.key) : undefined;
    if (attribute === undefined) fail("NotFoundError", "The attribute is not on this element");
    eraseAttribute(this, attribute);
    return attr;
  }

  toggleAttribute(name: string, force?: boolean): boolean {
    if (arguments.length === 0) throw new TypeError("toggleAttribute requires a name");
    name = validateLocalName(this.#normalName(name), false);
    const present = this.hasAttribute(name);
    const enabled = arguments.length === 1 ? !present : Boolean(force);
    if (present !== enabled) {
      if (enabled) this.setAttribute(name, "");
      else this.removeAttribute(name);
    }
    return enabled;
  }

  attachShadow(init: { mode?: unknown; delegatesFocus?: unknown; slotAssignment?: unknown; clonable?: unknown;
    serializable?: unknown }): ShadowRoot {
    if (arguments.length === 0) throw new TypeError("attachShadow requires a ShadowRootInit");
    if (init === null || typeof init !== "object" && typeof init !== "function") {
      throw new TypeError("The provided value is not of type 'ShadowRootInit'.");
    }
    // WebIDL reads dictionary members once, in lexicographic order.
    const clonable = Boolean(init.clonable);
    const delegatesFocus = Boolean(init.delegatesFocus);
    const modeValue = init.mode;
    if (modeValue === undefined) {
      throw new TypeError("Failed to read the 'mode' property from 'ShadowRootInit': Required member is undefined.");
    }
    const mode = enumValue(modeValue, ["open", "closed"] as const, "ShadowRootMode");
    const serializable = Boolean(init.serializable);
    const slotValue = init.slotAssignment;
    const slotAssignment = slotValue === undefined ? "named" :
      enumValue(slotValue, ["named", "manual"] as const, "SlotAssignmentMode");
    return attachShadowRoot(this, { mode, delegatesFocus, slotAssignment, clonable, serializable });
  }

  get shadowRoot(): ShadowRoot | null {
    const shadow = nodeState(this).shadow;
    return shadow !== undefined && shadowState(shadow).mode === "open" ? shadow : null;
  }

  get assignedSlot(): HTMLSlotElement | null { return findSlot(this, true); }

  getHTML(options?: GetHTMLOptions | null): string { return htmlWithShadowRoots(this, options); }
}
reflect(Element.prototype, { slot: "slot" });

// Attr nodes are created on demand and stay the same object while their
// attribute is on the element. A removed attribute's node keeps its last value.
type AttrState = { element: Element | null; key: string; detached: Attribute };
const attrStates = shared("document.attrStates", () => new WeakMap<Attr, AttrState>());
const attrNodes = shared("document.attrNodes", () => new WeakMap<Element, Map<string, Attr>>());
const attrToken = Symbol("Attr constructor");

function attrCache(element: Element): Map<string, Attr> {
  let cache = attrNodes.get(element);
  if (cache === undefined) attrNodes.set(element, cache = new Map());
  return cache;
}

function attrNode(element: Element, attribute: Attribute): Attr {
  const { key } = attribute.of;
  const cache = attrCache(element);
  let attr = cache.get(key);
  if (attr === undefined) cache.set(key, attr = new Attr(attrToken, element.ownerDocument, attribute, element));
  return attr;
}

function detachAttr(element: Element, key: string, attribute: Attribute): void {
  const cache = attrNodes.get(element);
  const attr = cache?.get(key);
  if (attr === undefined) return;
  cache!.delete(key);
  const state = attrStates.get(attr)!;
  state.element = null;
  state.detached = attribute;
  nodeState(attr).owner = element.ownerDocument;
}

export class Attr extends Node {
  constructor(token: symbol, owner: Document, attribute: Attribute, element: Element | null) {
    if (token !== attrToken) throw new TypeError("Illegal constructor");
    // Attr nodes stay out of the journal, so the node starts without an owner.
    super(0, ATTRIBUTE, null);
    nodeState(this).owner = owner;
    attrStates.set(this, { element, key: attribute.of.key, detached: attribute });
  }

  #attribute(): Attribute {
    const { element, key, detached } = attrStates.get(this)!;
    return element === null ? detached : nodeState(element).attributes?.get(key) ?? detached;
  }

  override [listenerFlagsChanged](): void {}
  override get ownerDocument(): Document {
    const element = attrStates.get(this)!.element;
    return element === null ? nodeState(this).owner! : element.ownerDocument;
  }
  override get nodeName(): string { return this.name; }
  override get nodeValue(): string { return this.value; }
  override set nodeValue(value: string | null) { this.value = value === null ? "" : value; }
  get namespaceURI(): string | null { return this.#attribute().namespaceURI; }
  get prefix(): string | null { return this.#attribute().prefix; }
  get localName(): string { return this.#attribute().localName; }
  get name(): string { return this.#attribute().name; }
  get ownerElement(): Element | null { return attrStates.get(this)!.element; }
  get specified(): boolean { return true; }

  get value(): string { return this.#attribute().value; }
  set value(value: string) {
    const state = attrStates.get(this)!;
    value = String(value);
    if (state.element === null) state.detached = new Attribute(state.detached.of, value);
    else writeAttribute(state.element, new Attribute(this.#attribute().of, value));
  }
}

function createAttr(document: Document, attribute: Attribute): Attr {
  return new Attr(attrToken, document, attribute, null);
}

const namedNodeMapToken = Symbol("NamedNodeMap constructor");
const namedNodeMapOwners = new WeakMap<NamedNodeMap, Element>();

function attributeRecords(element: Element): Attribute[] {
  syncStyle(element);
  return nodeState(element).attributes?.values() ?? [];
}

/** NamedNodeMap's supported property names leave out uppercase names of HTML elements in HTML documents. */
function namedAttributeNames(element: Element): string[] {
  const html = element.namespaceURI === HTML_NAMESPACE && documents.get(element.ownerDocument)!.html;
  return [...new Set(attributeRecords(element).map(({ name }) => name).filter(name => !html || !/[A-Z]/.test(name)))];
}

function indexKey(key: PropertyKey): number {
  if (typeof key !== "string") return -1;
  const index = Number(key);
  return Number.isInteger(index) && index >= 0 && String(index) === key ? index : -1;
}

export class NamedNodeMap implements Iterable<Attr> {
  readonly [index: number]: Attr;

  constructor(token: symbol, element: Element) {
    if (token !== namedNodeMapToken) throw new TypeError("Illegal constructor");
    const named = (key: PropertyKey): Attr | null =>
      typeof key === "string" && namedAttributeNames(element).includes(key) ? proxy.getNamedItem(key) : null;
    const proxy: NamedNodeMap = new Proxy(this, {
      get(target, key, receiver) {
        const index = indexKey(key);
        if (index >= 0) return target.item.call(receiver, index) ?? undefined;
        return Reflect.has(target, key) ? Reflect.get(target, key, receiver) : named(key) ?? undefined;
      },
      has(target, key) {
        const index = indexKey(key);
        return index >= 0 ? index < attributeRecords(element).length : Reflect.has(target, key) || named(key) !== null;
      },
      ownKeys(target) {
        return [...attributeRecords(element).map((_, index) => String(index)), ...namedAttributeNames(element), ...Reflect.ownKeys(target)];
      },
      getOwnPropertyDescriptor(target, key) {
        const index = indexKey(key);
        const value = index >= 0 ? proxy.item(index) : Reflect.has(target, key) ? null : named(key);
        if (value !== null) return { value, configurable: true, enumerable: index >= 0, writable: false };
        return Reflect.getOwnPropertyDescriptor(target, key);
      },
      set(target, key, value, receiver) {
        return indexKey(key) < 0 && named(key) === null && Reflect.set(target, key, value, receiver);
      },
      defineProperty(target, key, descriptor) {
        return indexKey(key) < 0 && named(key) === null && Reflect.defineProperty(target, key, descriptor);
      },
    });
    namedNodeMapOwners.set(proxy, element);
    return proxy;
  }

  get length(): number { return attributeRecords(namedNodeMapOwners.get(this)!).length; }

  item(index: number): Attr | null {
    const element = namedNodeMapOwners.get(this)!;
    const attribute = attributeRecords(element)[Number(index) >>> 0];
    return attribute === undefined ? null : attrNode(element, attribute);
  }

  getNamedItem(qualifiedName: string): Attr | null {
    if (arguments.length === 0) throw new TypeError("getNamedItem requires a name");
    return namedNodeMapOwners.get(this)!.getAttributeNode(String(qualifiedName));
  }

  getNamedItemNS(namespace: string | null, localName: string): Attr | null {
    if (arguments.length < 2) throw new TypeError("getNamedItemNS requires a namespace and a local name");
    return namedNodeMapOwners.get(this)!.getAttributeNodeNS(namespace, localName);
  }

  setNamedItem(attr: Attr): Attr | null { return namedNodeMapOwners.get(this)!.setAttributeNode(attr); }
  setNamedItemNS(attr: Attr): Attr | null { return namedNodeMapOwners.get(this)!.setAttributeNode(attr); }

  removeNamedItem(qualifiedName: string): Attr {
    const element = namedNodeMapOwners.get(this)!;
    const attr = element.getAttributeNode(String(qualifiedName));
    if (attr === null) fail("NotFoundError", "No attribute has this name");
    return element.removeAttributeNode(attr);
  }

  removeNamedItemNS(namespace: string | null, localName: string): Attr {
    const element = namedNodeMapOwners.get(this)!;
    const attr = element.getAttributeNodeNS(namespace, localName);
    if (attr === null) fail("NotFoundError", "No attribute has this namespace and local name");
    return element.removeAttributeNode(attr);
  }

  *[Symbol.iterator](): IterableIterator<Attr> {
    for (let index = 0; index < this.length; index++) yield this.item(index)!;
  }
}
Object.defineProperty(NamedNodeMap.prototype, Symbol.toStringTag, { value: "NamedNodeMap", configurable: true });

export const attributeChanged: unique symbol = sharedSymbol("document.attributeChanged") as typeof attributeChanged;

/**
 * Where document.ts calls the Popover API, which popover.ts installs after
 * this module has loaded. Until then nothing is a popover.
 */
export const popoverHooks = {
  /** A node was removed: popovers inside it stop showing. */
  removed(_document: Document, _node: Node): void {},
  /** The activation behavior of a button or input that names a popover. */
  invoker(_element: HTMLElement): ((canceled: boolean) => void) | undefined { return undefined; },
  /** Escape on a page: closes the topmost popover. */
  closeRequest(_document: Document): void {},
  /** A trusted primary pointer press or release was dispatched. */
  pointer(_document: Document, _type: "pointerdown" | "pointerup", _target: Node): void {},
  /** The `popover` or `popovertarget` attribute of an element changed. */
  attributeChanged(_element: HTMLElement, _name: string): void {},
  /** A dialog is about to open: a showing popover dialog cannot open as a modal, and the popovers it is not inside close. */
  dialogOpening(_dialog: HTMLDialogElement, _modal: boolean): void {},
};

/** Where document.ts tells form-validation.ts, which loads after it, of what happens to controls. */
export const formHooks = {
  /** An attribute of a control or fieldset changed that can make it valid or invalid. */
  attributeChanged(_control: Element, _name: string): void {},
  /** The value, or what is checked or selected. `edited` tells whether the user or a script did it. */
  changed(_control: Element, _edited?: boolean): void {},
  /** An invalid control went in or out of the tree. */
  moved(_control: Element): void {},
  /** A control came with the packed document. */
  parsed(_control: Element): void {},
  touched(_control: Element, _touched: boolean): void {},
  /** The engine is about to look at the page. */
  settle(_document: Document): void {},
  /** What a form-associated custom element submits. */
  entries(_control: Element): [string, string | DOMFile][] { return []; },
  /** Checks what a form is about to submit and tells the user what is wrong. */
  canSubmit(_form: HTMLFormElement, _submitter: HTMLElement | null): boolean { return true; },
};

/** Tells form-associated custom elements of their form and whether they are disabled, once either changed. */
export const associationHooks = {
  check(_element: HTMLElement): void {},
  /** A form went out of the tree, which others may name by its id. */
  formRemoved(_form: HTMLFormElement): void {},
  reset(_element: HTMLElement): void {},
};

const constrainingAttributes = new Set(["required", "pattern", "min", "max", "step", "minlength", "maxlength", "type", "multiple", "disabled",
  "readonly", "value", "checked", "name", "form", "size"]);

/** Whether the element is a dialog that is open as a modal, on top of the document's other content. */
export function isModalDialog(element: Element): boolean {
  return documents.find(element.ownerDocument)?.modalDialogs?.includes(element as HTMLDialogElement) ?? false;
}

export function stateOn(element: Element, mask: number, enabled: boolean): void {
  matchVersion++;
  journalFor(element)?.record(Opcode.SetState, nodeId(element), enabled ? mask : 0, mask);
}

/** Tells the engine what opened a popover, which is its anchor without a name. */
export function recordInvoker(popover: Element, invoker: Element | null): void {
  journalFor(popover)?.record(Opcode.SetInvoker, nodeId(popover), invoker === null ? 0 : nodeId(invoker), 0);
}

function writeValue(element: Element, value: string): void {
  matchVersion++;
  journalFor(element)?.record(Opcode.SetValue, nodeId(element), value, 0);
}

type Handler = ((event: Event) => unknown) | null;
export { reflectedEvent };

const clicking = new WeakSet<HTMLElement>();
type TextControl = HTMLInputElement | HTMLTextAreaElement;
const editableInputTypes = new Set(["text", "search", "url", "tel", "password", "email", "number"]);

export function textControl(element: EventTarget | null): element is TextControl {
  return implementsNode(element, HTMLTextAreaElement) || implementsNode(element, HTMLInputElement) && editableInputTypes.has(element.type);
}

function formControl(element: Element): element is HTMLInputElement | HTMLTextAreaElement | HTMLButtonElement | HTMLSelectElement {
  return implementsNode(element, HTMLInputElement) || implementsNode(element, HTMLTextAreaElement) ||
    implementsNode(element, HTMLButtonElement) || implementsNode(element, HTMLSelectElement);
}

export function disabledControl(element: Element): boolean {
  if (!formControl(element) && !isFormAssociated(element)) return false;
  if (element.hasAttribute("disabled")) return true;
  for (let parent = element.parentElement; parent !== null; parent = parent.parentElement) {
    if (parent.localName !== "fieldset" || parent.namespaceURI !== HTML_NAMESPACE || !parent.hasAttribute("disabled")) continue;
    const legend = [...parent.children].find(child => child.localName === "legend" && child.namespaceURI === HTML_NAMESPACE);
    if (!legend?.contains(element)) return true;
  }
  return false;
}

/** Propagate a changed inherited bit through light DOM. An explicit boundary
 * with unchanged effective state also leaves its entire subtree unchanged. */
function updateEditability(root: Node, inherited: boolean): void {
  if (nodeState(root).type !== ELEMENT || (root as Element).namespaceURI !== HTML_NAMESPACE) return;
  const pending: [Element, boolean][] = [[root as Element, inherited]];
  while (pending.length) {
    const [element, parentEditable] = pending.pop()!;
    const state = nodeState(element);
    const declaration = editingState(element);
    const editable = declaration === "inherit" ? parentEditable : declaration !== "false";
    if (editable === (state.editable ?? false)) continue;
    state.editable = editable;
    stateOn(element, ElementState.Editable, editable);
    for (const child of childrenOf(element)) {
      if (nodeState(child).type === ELEMENT && (child as Element).namespaceURI === HTML_NAMESPACE) pending.push([child as Element, editable]);
    }
  }
}

const isLink = (element: Element): boolean =>
  (element.localName === "a" || element.localName === "area") && element.hasAttribute("href");

function naturalTabIndex(element: FocusTarget): number {
  return formControl(element) || implementsNode(element, HTMLIFrameElement) || detailsForSummary(element) !== null ||
    isLink(element) ? 0 : -1;
}

function renderedStyle(element: Element, property: "display" | "visibility" | "white-space"): string {
  if (documents.get(element.ownerDocument)!.bindings !== undefined) {
    return nativeRead(element, 4, { property, pseudo: null }) as string;
  }
  if (property === "display") return element.style.getPropertyValue("display");
  for (let node: Element | null = element; node !== null; node = node.parentElement) {
    const value = node.style.getPropertyValue("visibility");
    if (value !== "" && value !== "inherit" && value !== "unset") return value;
  }
  return "visible";
}

/** The nearest element among the flat tree ancestors. */
function flatParentElement(node: Node): Element | null {
  for (let parent = flatTreeParent(node); parent !== null; parent = flatTreeParent(parent)) {
    if (implementsNode(parent, Element)) return parent;
  }
  return null;
}

/** A host renders its shadow tree, and only its assigned children. */
function unslotted(element: Element): boolean {
  return element.parentNode !== null && nodeState(element.parentNode).shadow !== undefined && !nodeState(element).assignedSlot;
}

function displayed(element: Element, known: Map<Element, boolean>): boolean {
  const cached = known.get(element);
  if (cached !== undefined) return cached;
  const parent = flatParentElement(element);
  const visible = !unslotted(element) && !element.hasAttribute("hidden") && !element.hasAttribute("inert") &&
    renderedStyle(element, "display") !== "none" && (parent === null || displayed(parent, known));
  known.set(element, visible);
  return visible;
}

/**
 * `displayed` right after a layout. An element with a box is rendered, and so
 * is all that is around it, which spares a style read for each of them.
 */
/** Whether an element has boxes. Without layout nothing tells, and it counts as there. */
export function hasBoxes(element: Element): boolean {
  return !hasLayout(element) || (nativeRead(element, 2) as Rect[]).length > 0;
}

function stillDisplayed(element: Element): boolean {
  if (!hasLayout(element) || !hasBoxes(element)) return displayed(element, new Map());
  for (let node: Element | null = element; node !== null; node = flatParentElement(node)) {
    if (node.hasAttribute("hidden") || node.hasAttribute("inert")) return false;
  }
  return true;
}

/** The elements that a script, a press or Tab can focus. */
export type FocusTarget = HTMLElement | SVGElement;

function focusTarget(node: Node | null): node is FocusTarget {
  return implementsNode(node, HTMLElement) || implementsNode(node, SVGElement);
}

export function focusable(element: FocusTarget, known = new Map<Element, boolean>()): boolean {
  if (!element.isConnected || disabledControl(element) || implementsNode(element, HTMLInputElement) && element.type === "hidden") return false;
  // The button of a file input leaves the focus to the input.
  if (implementsNode(element, HTMLButtonElement) && inputAround(element) !== undefined) return false;
  const modal = documents.find(element.ownerDocument)?.modalDialogs?.at(-1);
  if (modal && !flatTreeContains(modal, element)) return false;
  if (!(implementsNode(element, HTMLDialogElement) && element.open) && !/^[+-]?\d/.test(element.getAttribute("tabindex")?.trim() ?? "") &&
      // A link in editable content is text, and takes no focus of its own.
      (naturalTabIndex(element) < 0 || isLink(element) && isEditable(element)) && !isEditingHost(element)) return false;
  return displayed(element, known) && !["hidden", "collapse"].includes(renderedStyle(element, "visibility"));
}

/** The nearest explicit ARIA state governs focusable descendants. */
export function accessibilityDisabled(element: Element): boolean {
  if (disabledControl(element)) return true;
  for (let current: Element | null = element; current; current = flatParentElement(current)) {
    const state = current.getAttribute("aria-disabled")?.toLowerCase();
    if (state === "false") return false;
    if (state === "true") return current === element || focusTarget(element) && focusable(element);
  }
  return false;
}

/** The element and its flat tree ancestors, which hover, active and focus-within state follow. */
export function elementChain(target: Node | null): Element[] {
  const chain: Element[] = [];
  for (let node = target; node !== null; node = flatTreeParent(node)) {
    if (implementsNode(node, Element)) chain.push(node);
  }
  return chain;
}

/** The shadow hosts whose shadow trees contain the element: they match :focus with it. */
function focusHosts(element: Element): Element[] {
  const hosts: Element[] = [];
  for (let host = nodeState(rootOf(element)).host; host !== undefined; host = nodeState(rootOf(host)).host) hosts.push(host);
  return hosts;
}

function delegatesFocus(element: Element): boolean {
  const shadow = nodeState(element).shadow;
  return shadow !== undefined && shadowState(shadow).delegatesFocus;
}

/** HTML's focus delegate of a shadow host that delegates focus. */
function focusDelegate(host: Element, known = new Map<Element, boolean>()): FocusTarget | null {
  const shadow = nodeState(host).shadow;
  if (shadow === undefined || !shadowState(shadow).delegatesFocus) return null;
  for (const node of descendants(shadow)) {
    if (focusTarget(node) && node.hasAttribute("autofocus") && focusable(node, known)) return node;
  }
  for (const node of descendants(shadow)) {
    if (focusTarget(node) && focusable(node, known) && !delegatesFocus(node)) return node;
    if (implementsNode(node, Element) && delegatesFocus(node)) {
      const inner = focusDelegate(node, known);
      if (inner !== null) return inner;
    }
  }
  return null;
}

/** The focused element, without retargeting: document.activeElement shows its host instead. */
export function focusedElement(document: Document, fallback = true): Element | null {
  return documents.get(document)!.active ?? (fallback ? document.body ?? document.documentElement : null);
}

export function changeStateChain(previous: readonly Element[], next: readonly Element[], mask: number): void {
  const retained = new Set(next);
  const existing = new Set(previous);
  for (const element of previous) if (!retained.has(element)) stateOn(element, mask, false);
  for (const element of next) if (!existing.has(element)) stateOn(element, mask, true);
}

function childDocument(owner: Element | null): Document | undefined {
  if (!implementsNode(owner, HTMLIFrameElement)) return;
  return documents.find(owner.ownerDocument)?.frames?.children.get(owner);
}

export function ancestorsOfDocument(document: Document): Document[] {
  const path = [document];
  for (let owner = documents.find(document)?.frameOwner; owner; owner = documents.find(owner.ownerDocument)?.frameOwner) {
    path.push(owner.ownerDocument);
  }
  return path.reverse();
}

export function embeddingFrame(document: Document): HTMLIFrameElement | undefined {
  return documents.find(document)?.frameOwner;
}

export function focusedFrameDocument(document: Document): Document {
  let child: Document | undefined;
  while ((child = childDocument(documents.get(document)!.active))) document = child;
  return document;
}

export function focus(document: Document, next: FocusTarget | null, preventScroll: boolean, time?: number): void {
  if (next !== null && !focusable(next)) return;
  const state = documents.get(document)!;
  if (!state.frames) {
    setLocalFocus(document, next, preventScroll, time);
    return;
  }
  if (!state.view) return;
  const path = ancestorsOfDocument(document);
  const root = documents.get(path[0])!;
  const old = focusedFrameDocument(path[0]);
  const revision = root.browsingFocusRevision = (root.browsingFocusRevision ?? 0) + 1;
  if (old !== document) {
    if (path.slice(1).some(doc => {
      const owner = documents.get(doc)!.frameOwner!;
      return childDocument(owner) !== doc || !focusable(owner);
    })) return;
    if (!moveFrameFocus(path, old, revision, preventScroll, time) || !documents.get(document)!.view) return;
  }
  const child = childDocument(next);
  const previous = state.active;
  if (!child || next === previous) {
    setLocalFocus(document, next, preventScroll, time);
    return;
  }
  // Focusing a frame element focuses its window too. As in Chromium, the
  // window events come between the old element's blur and the frame's focus.
  setLocalFocus(document, next, preventScroll, time, false, true);
  const current = () => revision === root.browsingFocusRevision && state.active === next;
  if (!current()) return;
  state.frames.windowEvent("blur", time);
  if (!current()) return;
  documents.get(child)!.frames?.windowEvent("focus", time);
  if (!current()) return;
  dispatchTrustedEvent(next!, new FocusEvent("focus", { relatedTarget: previous, composed: true }), time);
  if (current()) {
    dispatchTrustedEvent(next!, new FocusEvent("focusin", { bubbles: true, relatedTarget: previous, composed: true }), time);
  }
}

/**
 * Moves the browsing context focus from `old` to the last document of `path`.
 * Returns false when a listener moved focus elsewhere or removed a frame.
 */
function moveFrameFocus(path: Document[], old: Document, revision: number, preventScroll: boolean, time?: number): boolean {
  const document = path[path.length - 1];
  const root = documents.get(path[0])!;
  // A focused subdocument is represented by its iframe in every ancestor.
  // Only the actual old and new focus targets receive element focus events.
  const oldPath = ancestorsOfDocument(old);
  for (const doc of oldPath.reverse()) {
    const state = documents.get(doc)!;
    const index = path.indexOf(doc);
    const owner = index >= 0 && index + 1 < path.length ? documents.get(path[index + 1])!.frameOwner! : null;
    if (owner !== null && owner === state.active) break;
    state.frames?.setFocus(null, true, time, childDocument(state.active) !== undefined, false);
    if (revision !== root.browsingFocusRevision) return false;
  }
  // The ancestors name their iframes before either window hears of the move.
  for (const doc of path.slice(1)) {
    const owner = documents.get(doc)!.frameOwner;
    if (!owner || childDocument(owner) !== doc) return false;
    documents.get(owner.ownerDocument)!.frames!.setFocus(owner, preventScroll, time, false, true, true);
    if (revision !== root.browsingFocusRevision || childDocument(owner) !== doc) return false;
  }
  documents.get(old)!.frames?.windowEvent("blur", time);
  if (revision !== root.browsingFocusRevision) return false;
  documents.get(document)!.frames?.windowEvent("focus", time);
  return revision === root.browsingFocusRevision;
}

/**
 * `window.focus()`: the window's document takes the keyboard, keeping its own
 * focused element. Unlike focusing the iframe element, it works on a frame
 * that is hidden or inert and fires nothing on the element, as in Chromium.
 */
function focusWindow(document: Document): void {
  const state = documents.get(document)!;
  if (!state.view || !state.frames) return;
  const path = ancestorsOfDocument(document);
  if (path.slice(1).some(doc => childDocument(documents.get(doc)!.frameOwner!) !== doc)) return;
  const old = focusedFrameDocument(path[0]);
  if (old === document) return;
  const root = documents.get(path[0])!;
  const revision = root.browsingFocusRevision = (root.browsingFocusRevision ?? 0) + 1;
  moveFrameFocus(path, old, revision, true);
}

/** What script asked of the focus ring of the element it is focusing. */
const askedFocusVisible = new WeakMap<Element, boolean>();

function setLocalFocus(document: Document, next: FocusTarget | null, preventScroll: boolean, time?: number,
                       silentBlur = false, silentFocus = false, anyElement = false): void {
  const state = documents.get(document)!;
  const previous = state.active;
  const allowed = (element: FocusTarget) => anyElement || focusable(element);
  if (previous === next || next !== null && !allowed(next)) return;
  const revision = ++state.focusRevision;
  if (previous !== null) {
    finishComposition(document, time);
    if (implementsNode(previous, HTMLInputElement)) controlOf(previous)?.leaving?.(previous, time);
    closePopup(previous, time);
    if (revision !== state.focusRevision) return;
    state.active = null;
    stateOn(previous, ElementState.Focus | ElementState.FocusVisible, false);
    for (const host of focusHosts(previous)) stateOn(host, ElementState.Focus, false);
    journalFor(previous)?.record(Opcode.Focus, nodeId(previous), FocusFlags.Blur, 0);
    publishSelection(document);
    if (textControl(previous)) commitChange(previous, time);
    else if (implementsNode(previous, HTMLSelectElement)) selectBlurred(previous);
    if (revision !== state.focusRevision) return;
    if (!silentBlur) dispatchTrustedEvent(previous, new FocusEvent("blur", { relatedTarget: next, composed: true }), time);
    const relatedTarget = revision === state.focusRevision ? next : null;
    if (!silentBlur) dispatchTrustedEvent(previous, new FocusEvent("focusout", { bubbles: true, relatedTarget, composed: true }), time);
    if (revision !== state.focusRevision) return;
  }
  if (next !== null && allowed(next)) {
    state.active = state.tabStart = next;
    state.focusHidden = askedFocusVisible.get(next) === false;
    state.focusVisible = askedFocusVisible.get(next) ?? (state.keyboardModality || !state.focusedByPress || textControl(next) || isEditingHost(next));
    stateOn(next, ElementState.Focus | (state.focusVisible ? ElementState.FocusVisible : 0), true);
    for (const host of focusHosts(next)) stateOn(host, ElementState.Focus, true);
    journalFor(next)?.record(Opcode.Focus, nodeId(next), preventScroll ? FocusFlags.PreventScroll : 0, 0);
    if (implementsNode(next, HTMLInputElement)) {
      controlOf(next)?.focused?.(next, state.tabBackwards === true);
      watchSuggestions(next);
    }
    if (textControl(next)) textControlFocused(next, selectionFor(next));
    else if (isEditingHost(next)) editingHostFocused(next, renderedStyle);
    publishSelection(document);
  }
  const chain = elementChain(state.active);
  changeStateChain(state.focusChain, chain, ElementState.FocusWithin);
  state.focusChain = chain;
  if (state.active !== null && !silentFocus) {
    dispatchTrustedEvent(state.active, new FocusEvent("focus", { relatedTarget: previous, composed: true }), time);
    if (revision === state.focusRevision) {
      dispatchTrustedEvent(state.active, new FocusEvent("focusin", { bubbles: true, relatedTarget: previous, composed: true }), time);
    }
  }
}

/**
 * HTML's focus fixup rule, which each rendering update runs after layout and
 * resize observers: when the focused element is no longer focusable (it was
 * disabled, hidden, made inert or lost its tabindex), the viewport takes
 * focus. As in Chromium, the element gets trusted blur and focusout with no
 * related target, and nothing gets focus or focusin. Returns whether focus
 * moved, so the frame can lay out what the handlers changed.
 */
export function runFocusFixup(document: Document): boolean {
  const active = documents.find(document)?.active ?? null;
  // A frame holding the focus keeps it however its iframe is styled.
  if (active === null || childDocument(active) || focusable(active, new Map([[active, stillDisplayed(active)]]))) return false;
  focus(document, null, true);
  return true;
}

/**
 * Takes the focus from an element that is about to leave its place in the tree.
 * As in Chromium, it is still there when it gets change, blur and focusout.
 * Returns whether listeners can have run.
 */
function blurRemoved(nodes: Iterable<Node>): boolean {
  for (const node of nodes) {
    if (node.parentNode === null) continue;
    const document = ownerOf(node);
    const state = documents.get(document);
    const active = state?.active ?? null;
    if (active === null || childDocument(active) || !shadowIncludingContains(node, active)) continue;
    let before = node.previousSibling;
    while (before?.lastChild) before = before.lastChild;
    state!.tabStart = before ?? node.parentNode;
    setLocalFocus(document, null, true, undefined, state!.windowFocused === false);
    return true;
  }
  return false;
}

/**
 * Applies a host task: the window gained or lost focus, or was hidden or shown.
 * As in Chromium, losing focus blurs the focused element (blur, focusout) and
 * then the window; regaining it focuses the window and then the element again;
 * `document.activeElement` does not change. Visibility changes fire
 * visibilitychange on the document.
 */
export function dispatchWindowState(document: Document, focused: boolean, visible: boolean, time?: number): void {
  const leaf = focusedFrameDocument(document);
  const pending = [document];
  while (pending.length) {
    const doc = pending.pop()!;
    const frames = documents.get(doc)!.frames;
    if (frames) {
      pending.push(...frames.children.values());
      frames.windowState(focused, visible, doc === leaf, time);
    } else applyWindowState(doc, focused, visible, doc === leaf, time);
  }
}

function applyWindowState(document: Document, focused: boolean, visible: boolean, notifyFocus: boolean, time?: number): void {
  const state = documents.get(document)!;
  const view = state.view;
  const wasFocused = state.windowFocused !== false;
  const wasVisible = state.windowVisible !== false;
  state.windowFocused = focused;
  state.windowVisible = visible;
  if (wasFocused && !focused) state.inputWindowBlur?.();
  if (wasVisible !== visible) {
    dispatchTrustedEvent(document, new Event("visibilitychange", { bubbles: true }), time);
  }
  if (wasFocused === focused || view === null || !notifyFocus) return;
  const active = state.active;
  if (!focused) {
    if (active !== null) {
      if (implementsNode(active, HTMLSelectElement)) selectBlurred(active);
      dispatchTrustedEvent(active, new FocusEvent("blur", { composed: true }), time);
      dispatchTrustedEvent(active, new FocusEvent("focusout", { bubbles: true, composed: true }), time);
    }
    dispatchTrustedEvent(view as EventTarget, new FocusEvent("blur"), time);
  } else {
    dispatchTrustedEvent(view as EventTarget, new FocusEvent("focus"), time);
    if (state.active !== null && state.active === active) {
      dispatchTrustedEvent(active, new FocusEvent("focus", { composed: true }), time);
      dispatchTrustedEvent(active, new FocusEvent("focusin", { bubbles: true, composed: true }), time);
    }
  }
}

/**
 * Focus the editing host a script selected in, without scrolling to it. As in
 * Chromium, only the document that has the page's focus moves it.
 */
export function focusSelectedHost(document: Document, host: HTMLElement): void {
  const state = documents.get(document)!;
  if (state.view === null || state.active === host) return;
  if (state.frames && focusedFrameDocument(ancestorsOfDocument(document)[0]) !== document) return;
  focus(document, host, true);
}

/** A press focuses what is already under the pointer, so nothing scrolls. */
export function focusFromPointer(document: Document, target: Element | null, time: number, preventScroll = true, at?: { x: number; y: number }): void {
  const path = elementChain(target);
  let next: FocusTarget | null = null;
  for (const node of path) {
    if (!focusTarget(node)) continue;
    if (delegatesFocus(node)) {
      // A click in a host that delegates focus keeps focus inside it, or
      // moves focus to its focus delegate.
      const active = documents.get(document)!.active;
      if (active !== null && shadowIncludingContains(node, active)) return;
      next = focusDelegate(node);
      if (next !== null) break;
    } else if (focusable(node)) {
      next = node;
      break;
    }
  }
  if (next !== null && textControl(next) && !selections.has(next)) moveCaret(next, textOf(next));
  // The caret is in place before the focus shows it, so the field does not scroll away from the press.
  const hit = at !== undefined && next !== null && next !== documents.get(document)!.active && textControl(next) ?
    pointerTextOffset(next, at.x, at.y) : null;
  if (hit !== null) setTextSelection(next as TextControl, hit.offset, hit.offset, undefined, false);
  // A press that moves no focus leaves the keyboard in charge of the focus ring.
  const state = documents.get(document)!;
  if (next !== state.active) {
    state.keyboardModality = false;
    if (next !== null) state.focusedByPress = true;
  }
  focus(document, next, preventScroll, time);
  startTabAt(document, target);
}

/** Tab goes on from where a press was, also from one that a listener prevented. */
export function startTabAt(document: Document, target: Element | null): void {
  const state = documents.get(document)!;
  if (state.active === null) state.tabStart = target;
}

type TextUnit = { start: number; end: number };
export type PointerSelection = { control: TextControl; base: TextUnit; clickCount: number };

function pointerTextOffset(control: TextControl, x: number, y: number): { offset: number; upstream: boolean } | null {
  if (!control.isConnected || disabledControl(control)) return null;
  try {
    const hit = nativeRead(control, 12, { x, y });
    if (!Array.isArray(hit)) return null;
    const [[, offset, upstream]] = hit as [[number, number, boolean]];
    return { offset, upstream };
  } catch {
    // Controls that lack laid-out text have no offset to select.
    return null;
  }
}

/** The word or paragraph around an offset, though not where a password has words. */
function clickedUnit(control: TextControl, offset: number, clickCount: number, spaces = false): TextUnit {
  if (clickCount > 1 && concealed(control)) return { start: 0, end: textOf(control).length };
  return clickedText(textOf(control), offset, clickCount, spaces);
}

/** Select from the unit a press took to the one under the pointer. */
function selectUnits({ control, base, clickCount }: PointerSelection, to: TextUnit, upstream = false): void {
  const backward = to.start < base.start;
  const [anchor, focus] = backward ? [base.end, to.start] : [base.start, to.end];
  setTextSelection(control, Math.min(anchor, focus), Math.max(anchor, focus), backward ? "backward" : "forward", false, false,
    { upstream, x: null, press: clickCount > 1 ? { base, clickCount } : null });
}

export function beginPointerSelection(document: Document, target: Element, x: number, y: number, clickCount: number, extend: boolean): PointerSelection | null {
  const control = focusedElement(document);
  if (!textControl(control) || !control.contains(target)) return null;
  finishComposition(document);
  const hit = focusedElement(document) === control ? pointerTextOffset(control, x, y) : null;
  if (hit === null) return null;
  const { offset, upstream } = hit;
  const spaces = clickCount === 2 && documents.get(document)!.platform?.windows === true;
  if (!extend) {
    const press = { control, clickCount, base: clickedUnit(control, offset, clickCount) };
    selectUnits(press, spaces ? clickedUnit(control, offset, clickCount, true) : press.base, upstream && clickCount === 1);
    return press;
  }
  const { start, end, direction } = selectionFor(control);
  const anchor = direction === "backward" ? end : start;
  // A press after a double click goes on by words, and after a triple click by paragraphs.
  const press = { control, ...caretStates.get(control)?.press ?? { base: { start: anchor, end: anchor }, clickCount: 1 } };
  selectUnits(press, clickedUnit(control, offset, press.clickCount), upstream && press.clickCount === 1);
  return press;
}

/** Whether a press in the focused field is on the text it has selected. */
export function pressedOnSelection(document: Document, x: number, y: number): boolean {
  const control = focusedElement(document);
  const hit = textControl(control) ? pointerTextOffset(control, x, y) : null;
  if (hit === null) return false;
  const { start, end } = selectionFor(control as TextControl);
  return start < hit.offset && hit.offset < end;
}

export function updatePointerSelection(press: PointerSelection, x: number, y: number): void {
  const { control, clickCount } = press;
  if (focusedElement(control.ownerDocument) !== control || press.base.end > textOf(control).length) return;
  const hit = pointerTextOffset(control, x, y);
  if (hit !== null) selectUnits(press, clickedUnit(control, hit.offset, clickCount), hit.upstream && clickCount === 1);
}

/** A press in a field reports what it selected once it is released. */
export function endPointerSelection({ control }: PointerSelection): void {
  const { start, end } = selectionFor(control);
  if (start !== end) notifySelect(control);
}

export function noteKeyboardModality(document: Document): void {
  const state = documents.get(document)!;
  state.keyboardModality = true;
  if (state.active !== null && !state.focusVisible && !state.focusHidden) {
    state.focusVisible = true;
    stateOn(state.active, ElementState.FocusVisible, true);
  }
}

/** A focus navigation scope owner: a shadow host, or a slot in a shadow tree. */
function scopeOwner(element: Element): boolean {
  return nodeState(element).shadow !== undefined ||
    implementsNode(element, HTMLSlotElement) && nodeState(rootOf(element)).host !== undefined;
}

/** Children in the flat tree, which is also how focus navigation scopes nest. */
function flatChildren(node: Node): readonly Node[] {
  const shadow = nodeState(node).shadow;
  if (shadow !== undefined) return childrenOf(shadow);
  if (implementsNode(node, HTMLSlotElement) && nodeState(rootOf(node)).host !== undefined) {
    const assigned = slotState(node).assigned;
    if (assigned.length !== 0) return assigned;
  }
  return childrenOf(node);
}

function flatTreeOrder(root: Node): Node[] {
  const order: Node[] = [];
  const pending = [...flatChildren(root)].reverse();
  while (pending.length !== 0) {
    const node = pending.pop()!;
    order.push(node);
    const child = implementsNode(node, Element) ? childDocument(node) : undefined;
    const children = flatChildren(child ?? node);
    for (let index = children.length - 1; index >= 0; index--) pending.push(children[index]);
  }
  return order;
}

function tabindexAttribute(element: Element): number | null {
  const attribute = element.getAttribute("tabindex")?.trim();
  return attribute && /^[+-]?\d/.test(attribute) ? Number.parseInt(attribute, 10) | 0 : null;
}

/**
 * HTML's flattened tabindex-ordered focus navigation scope: each scope is
 * ordered by tabindex on its own, and a scope owner's scope follows it.
 */
function navigationOrder(owner: Node, known: Map<Element, boolean>): FocusTarget[] {
  const candidates: { element: FocusTarget; index: number; stop: boolean; owns: boolean }[] = [];
  const pending = [...flatChildren(owner)].reverse();
  while (pending.length !== 0) {
    const node = pending.pop()!;
    if (!implementsNode(node, Element)) continue;
    const owns = scopeOwner(node);
    if (focusTarget(node)) {
      const attribute = tabindexAttribute(node);
      const stop = (!implementsNode(node, HTMLDialogElement) || attribute !== null) && (attribute === null || attribute >= 0) && !delegatesFocus(node) && focusable(node, known);
      if ((stop || owns) && (attribute === null || attribute >= 0)) {
        candidates.push({ element: node, index: attribute ?? 0, stop, owns });
      }
    }
    if (owns) continue;
    const children = childrenOf(node);
    for (let index = children.length - 1; index >= 0; index--) pending.push(children[index]);
  }
  candidates.sort((a, b) => (a.index || Infinity) - (b.index || Infinity));
  const order: FocusTarget[] = [];
  for (const { element, stop, owns } of candidates) {
    if (stop) {
      const child = childDocument(element);
      const nested = child && navigationOrder(child, known);
      if (nested?.length) order.push(...nested);
      else order.push(element);
    }
    if (owns) order.push(...navigationOrder(element, known));
  }
  return order;
}

export function moveTabFocus(document: Document, backwards: boolean, time: number): void {
  const known = new Map<Element, boolean>();
  const root = ancestorsOfDocument(document)[0];
  const order = navigationOrder(root, known);
  const owner = documents.get(document)!.frameOwner;
  const { active, tabStart } = documents.get(document)!;
  const previous: Node | null = active ?? owner ?? (tabStart?.isConnected ? tabStart : null);
  const radioGroups = new Map<string, Map<HTMLFormElement | Document, HTMLInputElement>>();
  for (const node of order) {
    if (!implementsNode(node, HTMLInputElement) || node.type !== "radio" || node.name === "") continue;
    let groups = radioGroups.get(node.name);
    if (groups === undefined) radioGroups.set(node.name, groups = new Map());
    const form = node.form ?? node.ownerDocument;
    const picked = groups.get(form);
    if (picked === undefined || node === previous || picked !== previous && (node.checked || backwards && !picked.checked)) {
      groups.set(form, node);
    }
  }
  const stops = order.filter(node => !implementsNode(node, HTMLInputElement) || node.type !== "radio" ||
    node.name === "" || radioGroups.get(node.name)!.get(node.form ?? node.ownerDocument) === node);
  const step = backwards ? -1 : 1;
  const index = previous === null ? -1 : stops.indexOf(previous as FocusTarget);
  let next: FocusTarget | null;
  if (index < 0 && previous !== null) {
    const traversal = flatTreeOrder(root);
    const position = traversal.indexOf(previous);
    const natural = stops.filter(node => (tabindexAttribute(node) ?? 0) === 0);
    if (backwards) natural.reverse();
    next = natural.find(node => (traversal.indexOf(node) - position) * step > 0) ?? null;
    if (next === null && backwards) next = stops.filter(node => node.tabIndex > 0).at(-1) ?? null;
  } else {
    next = stops[index < 0 && backwards ? stops.length - 1 : index + step] ?? null;
  }
  const destination = next?.ownerDocument ?? root;
  // Past the last one, the next Tab starts over.
  if (next === null) documents.get(root)!.tabStart = documents.get(document)!.tabStart = null;
  const enter = documents.get(destination)!.frames?.tabFocus ?? tabFocus;
  const state = documents.get(destination)!;
  state.tabBackwards = backwards;
  try { enter(destination, next, time); } finally { state.tabBackwards = false; }
}

function tabFocus(document: Document, next: FocusTarget | null, time: number): void {
  // Tab selects what an input holds. A textarea gets its caret back.
  const field = next !== null && implementsNode(next, HTMLInputElement) && textControl(next) ? next : null;
  const selected = field !== null && placeSelection(field, 0, textOf(field).length);
  noteKeyboardModality(document);
  documents.get(document)!.focusedByPress = false;
  focus(document, next, false, time);
  if (selected) notifySelect(field);
}

export function reflect(prototype: object, fields: Record<string, string>, boolean = false): void {
  for (const [property, attribute] of Object.entries(fields)) {
    Object.defineProperty(prototype, property, {
      configurable: true, enumerable: true,
      get(this: Element) { return boolean ? this.hasAttribute(attribute) : this.getAttribute(attribute) ?? ""; },
      set: ceWrap(function (this: Element, value: unknown) {
        reflectAttribute(this, attribute, boolean ? Boolean(value) : String(value));
      }),
    });
  }
}

/** The ARIA properties that take text. Those that take elements are not there. */
export const ariaNames = ["Atomic", "AutoComplete", "BrailleLabel", "BrailleRoleDescription", "Busy", "Checked", "ColCount", "ColIndex",
  "ColIndexText", "ColSpan", "Current", "Description", "Disabled", "Expanded", "HasPopup", "Hidden", "Invalid", "KeyShortcuts", "Label", "Level",
  "Live", "Modal", "MultiLine", "MultiSelectable", "Orientation", "Placeholder", "PosInSet", "Pressed", "ReadOnly", "Relevant", "Required",
  "RoleDescription", "RowCount", "RowIndex", "RowIndexText", "RowSpan", "Selected", "SetSize", "Sort", "ValueMax", "ValueMin", "ValueNow",
  "ValueText"];

/** Reflects an attribute as text or null, which removes it. */
function reflectNullable(prototype: object, property: string, attribute: string): void {
  Object.defineProperty(prototype, property, {
    configurable: true, enumerable: true,
    get(this: Element) { return this.getAttributeNS(null, attribute); },
    set: ceWrap(function (this: Element, value: unknown) {
      reflectAttribute(this, attribute, value === null || value === undefined ? false : String(value));
    }),
  });
}
reflectNullable(Element.prototype, "role", "role");
for (const name of ariaNames) reflectNullable(Element.prototype, "aria" + name, "aria-" + name.toLowerCase());

function reflectAttribute(element: Element, name: string, value: string | boolean): void {
  const previous = nodeState(element).attributes?.get(attributeKey(null, name));
  if (value === false) {
    if (previous !== undefined) eraseAttribute(element, previous);
  } else if (value !== true || previous === undefined) {
    writeAttribute(element, new Attribute(plainName(name), value === true ? "" : value));
  }
}

// Set while vellium-dom itself constructs an element, so the HTML element
// constructor steps apply only to script-defined custom element classes.
let internalElement = false;
let builtinInterfaces: Set<Function> | undefined;

function isBuiltinInterface(constructor: Function): boolean {
  builtinInterfaces ??= new Set<Function>([HTMLElement, HTMLUnknownElement, TemplateElement, ...htmlElementTypes.values()]);
  return builtinInterfaces.has(constructor);
}

/** The attributes that `HTMLElement` does something for. */
const watchedAttributes = new Set(["popover", "popovertarget", "contenteditable", "href", "disabled", "readonly"]);
/** The controls that can have a constraint, by the names of their elements. */
const constrainable = new Set(["input", "textarea", "select"]);

/** The members that HTML and SVG elements share, each on both prototypes as in browsers. */
const focusMembers: ThisType<FocusTarget> = {
  get tabIndex(): number {
    const attribute = this.getAttribute("tabindex")?.trim();
    if (attribute && /^[+-]?\d/.test(attribute)) return Number.parseInt(attribute, 10) | 0;
    return naturalTabIndex(this);
  },

  set tabIndex(value: number) { this.setAttribute("tabindex", String(value | 0)); },

  focus(options?: { preventScroll?: boolean; focusVisible?: boolean }): void {
    let target: FocusTarget | null = this;
    if (delegatesFocus(this)) {
      const active = documents.get(this.ownerDocument)!.active;
      if (active !== null && shadowIncludingContains(this, active)) return;
      target = focusDelegate(this);
      if (target === null) return;
    }
    const visible = options?.focusVisible;
    if (visible !== undefined) askedFocusVisible.set(target, Boolean(visible));
    try {
      focus(this.ownerDocument, target, Boolean(options?.preventScroll));
    } finally {
      askedFocusVisible.delete(target);
    }
  },

  blur(): void {
    const active = documents.get(this.ownerDocument)!.active;
    if (active !== null && retarget(active, this) === this) focus(this.ownerDocument, null, false);
  },
};

export class HTMLElement extends Element {
  declare tabIndex: number;
  declare focus: (options?: { preventScroll?: boolean; focusVisible?: boolean }) => void;
  declare blur: () => void;
  declare onclick: Handler;
  declare oninput: Handler;
  declare title: string;
  declare hidden: boolean;
  declare lang: string;
  declare dir: string;

  constructor(...args: ConstructorParameters<typeof Element>) {
    if (internalElement) {
      internalElement = false;
      super(...args);
      return;
    }
    const target = htmlElementConstructor(new.target, isBuiltinInterface, HTMLElement);
    if (nodes.has(target)) return target as HTMLElement;
    const definition = target as CustomElementDefinition;
    const document = definition.document;
    const id = allocate(document);
    recordElement(document, id, definition.localName, HTML_NAMESPACE);
    super(definition.localName, HTML_NAMESPACE, id, document, null);
    // A NewTarget whose prototype is not an object leaves the ordinary-object fallback.
    if (Object.getPrototypeOf(this) === Object.prototype) Object.setPrototypeOf(this, HTMLElement.prototype);
    markCustom(this, definition);
  }

  get contentEditable(): string { return editingState(this); }
  set contentEditable(value: string) { setEditingState(this, value); }
  get isContentEditable(): boolean { return isEditable(this); }
  get inputMode(): string { return inputMode(this); }
  set inputMode(value: string) { this.setAttribute("inputmode", String(value)); }

  get innerText(): string {
    const bindings = documents.get(this.ownerDocument)!.bindings;
    return renderedInnerText(this, bindings === undefined ?
      (element, property) => element.style.getPropertyValue(property) :
      (element, property) => nativeRead(element, 4, { property, pseudo: null }) as string);
  }

  set innerText(value: string) {
    const lines = (value === null ? "" : String(value)).split(/\r\n?|\n/);
    const children: Node[] = [];
    for (const [index, line] of lines.entries()) {
      if (index !== 0) children.push(this.ownerDocument.createElement("br"));
      if (line !== "") children.push(this.ownerDocument.createTextNode(line));
    }
    this.replaceChildren(...children);
  }

  get draggable(): boolean {
    const value = lowerAscii(this.getAttribute("draggable") ?? "");
    if (value === "true" || value === "false") return value === "true";
    return this.localName === "img" || this.localName === "a" && this.hasAttribute("href");
  }

  set draggable(value: boolean) { this.setAttribute("draggable", String(Boolean(value))); }

  /** What the nearest element that says something says. Nothing checks spelling, so no more than that. */
  get spellcheck(): boolean {
    for (let element: Element | null = this; element !== null; element = element.parentElement) {
      const value = element.getAttribute("spellcheck")?.toLowerCase();
      if (value === "false") return false;
      if (value === "true" || value === "") return true;
    }
    return true;
  }
  set spellcheck(value: boolean) { this.setAttribute("spellcheck", String(Boolean(value))); }

  /** What the nearest element that says something says. Nothing translates, so no more than that. */
  get translate(): boolean {
    for (let element: Element | null = this; element !== null; element = element.parentElement) {
      const value = element.getAttribute("translate")?.toLowerCase();
      if (value === "no") return false;
      if (value === "yes" || value === "") return true;
    }
    return true;
  }
  set translate(value: boolean) { this.setAttribute("translate", value ? "yes" : "no"); }

  click(): void {
    if (disabledControl(this) || clicking.has(this)) return;
    clicking.add(this);
    try {
      this.dispatchEvent(new PointerEvent("click", { bubbles: true, cancelable: true, composed: true, pointerId: -1 }));
    } finally {
      clicking.delete(this);
    }
  }

  override [eventActivation](event: MouseEvent): ((canceled: boolean) => void) | undefined {
    return activation(this, event);
  }

  [attributeChanged](name: string, _oldValue?: string | null): void {
    if (constrainingAttributes.has(name)) {
      if (constrainable.has(this.localName) || name === "disabled" && this.localName === "fieldset") formHooks.attributeChanged(this, name);
      if ((name === "disabled" || name === "form" || name === "readonly") && isFormAssociated(this)) associationHooks.check(this);
    }
    if (!watchedAttributes.has(name)) return;
    if (name === "popover" || name === "popovertarget") popoverHooks.attributeChanged(this, name);
    if (name === "contenteditable") {
      const parent = this.parentElement;
      updateEditability(this, parent !== null && !!nodeState(parent).editable);
      // The selection and its host are in the document. An editor sets this on each element before it goes in.
      if (this.isConnected) publishSelection(this.ownerDocument);
    }
    if (name === "href" && this.localName === "base") documents.get(this.ownerDocument)!.baseElements = true;
    if (name === "disabled" && (implementsNode(this, HTMLInputElement) || implementsNode(this, HTMLTextAreaElement) ||
      implementsNode(this, HTMLSelectElement) || implementsNode(this, HTMLOptionElement) || implementsNode(this, HTMLButtonElement) ||
      this.localName === "fieldset" || this.localName === "optgroup")) {
      stateOn(this, ElementState.Disabled, this.hasAttribute(name));
    }
    if (name === "readonly" && (implementsNode(this, HTMLInputElement) || implementsNode(this, HTMLTextAreaElement))) {
      stateOn(this, ElementState.ReadOnly, this.hasAttribute(name));
    }
  }
}
reflect(HTMLElement.prototype, { title: "title", lang: "lang", dir: "dir", accessKey: "accesskey" });
reflect(HTMLElement.prototype, { hidden: "hidden", inert: "inert" }, true);
// GlobalEventHandlers: HTML and SVG elements, documents and windows share them.
const globalEventHandlers = ["click", "dblclick", "input", "change", "toggle", "beforetoggle", "focus", "blur", "error", "load", "reset", "submit", "beforeinput",
  "contextmenu", "auxclick", "close", "invalid", "formdata", "scroll", "scrollend",
  "focusin", "focusout", "select", "selectstart", "selectionchange", "search", "cancel", "copy", "cut", "paste", "compositionstart", "compositionupdate", "compositionend", "keydown", "keyup", "keypress", "wheel", "touchmove", "mousedown", "mouseup", "mousemove",
  "mouseover", "mouseout", "mouseenter", "mouseleave", "pointerdown", "pointerup", "pointermove", "pointercancel",
  "pointerover", "pointerout", "pointerenter", "pointerleave", "gotpointercapture", "lostpointercapture",
  "dragstart", "drag", "dragenter", "dragleave", "dragover", "drop", "dragend",
  "transitionrun", "transitionstart", "transitionend", "transitioncancel",
  "animationstart", "animationiteration", "animationend", "animationcancel"];
for (const name of [...globalEventHandlers, "slotchange"]) {
  reflectedEvent(HTMLElement.prototype, name);
}

export function formFor(element: HTMLElement): HTMLFormElement | null {
  const explicit = element.getAttribute("form");
  if (explicit !== null) {
    const form = element.isConnected && element.ownerDocument.getElementById(explicit);
    return implementsNode(form, HTMLFormElement) ? form : null;
  }
  for (let parent = element.parentElement; parent !== null; parent = parent.parentElement) {
    if (implementsNode(parent, HTMLFormElement)) return parent;
  }
  return null;
}

const selectionTypes = new Set(["text", "search", "url", "tel", "password"]);
type ControlSelection = { start: number; end: number; direction: "forward" | "backward" };
const selections = new WeakMap<TextControl, ControlSelection>();

function selectionFor(element: TextControl): ControlSelection {
  const { start, end, direction } = selections.get(element) ?? { start: 0, end: 0, direction: "forward" };
  return { start: Math.min(start, textOf(element).length), end: Math.min(end, textOf(element).length), direction };
}

/** What a field's caret keeps beside its offsets, until the selection changes. */
type CaretState = {
  /** At a soft wrap, the caret shows at the end of the line before. */
  upstream: boolean;
  /** The horizontal place that moving up and down keeps. */
  x: number | null;
  /** The words or paragraphs a repeated click took. */
  press: { base: TextUnit; clickCount: number } | null;
};
const caretStates = new WeakMap<TextControl, CaretState>();

let scripted = false;

/** Changes the text or the selection of a field for a script, which scrolls nothing. */
function byScript<T>(change: () => T): T {
  const outer = scripted;
  scripted = true;
  try {
    return change();
  } finally {
    scripted = outer;
  }
}

function writeSelection(element: TextControl, selection: ControlSelection): void {
  const caret = caretStates.get(element);
  // The words or lines a click takes may end out of view, which moves nothing under the pointer.
  journalFor(element)?.record(Opcode.SetSelection, nodeId(element), selection.start, selection.end,
    (selection.direction === "backward" ? SELECTION_BACKWARD : 0) | (caret?.upstream ? SELECTION_UPSTREAM : 0) |
    (scripted || caret?.press ? SELECTION_KEEP_SCROLL : 0));
}

/** What the user selected is told at once, before the selectionchange. */
function notifySelect(element: TextControl): void {
  dispatchTrustedEvent(element, new Event("select", { bubbles: true }));
}

/** What a script selected is told in the next frame. */
function queueSelect(element: TextControl): void {
  const state = documents.get(element.ownerDocument)!;
  (state.selected ??= []).push(element);
  if (state.bindings === undefined) queueDocumentTask(element.ownerDocument, () => dispatchSelect(element.ownerDocument));
}

/** Chromium sends the select events with the scroll events of a frame, after selectionchange. */
export function dispatchSelect(document: Document): void {
  const state = documents.get(document)!;
  const fields = state.selected ?? [];
  state.selected = undefined;
  for (const field of fields) notifySelect(field);
}

function setTextSelection(element: TextControl, start: number, end: number, direction?: string, notify = true, preview = false,
                          caret?: CaretState): void {
  end = Math.min(end, textOf(element).length);
  start = Math.min(start, end);
  const next: ControlSelection = { start, end, direction: direction === "backward" ? "backward" : "forward" };
  const previous = selectionFor(element);
  const upstream = caretStates.get(element)?.upstream ?? false;
  if (caret === undefined) caretStates.delete(element);
  else caretStates.set(element, caret);
  selections.set(element, next);
  const unchanged = start === previous.start && end === previous.end && next.direction === previous.direction;
  if (unchanged && upstream === (caret?.upstream ?? false)) return;
  const composition = compositions.get(element.ownerDocument);
  if (!preview && textControl(element) && !(composition?.control === element && composition.preview)) writeSelection(element, next);
  if (unchanged) return;
  if (textControl(element)) textControlSelectionChanged(element, next);
  if (!notify) return;
  endHistoryGroup(element);
  queueSelect(element);
}

/** A key moved the selection, which only a selection of text reports. */
function moveSelection(control: TextControl, anchor: number, focus: number, caret?: CaretState): void {
  if (placeSelection(control, anchor, focus, caret)) notifySelect(control);
}

/** Moves the selection and says whether it holds other text than before. */
function placeSelection(control: TextControl, anchor: number, focus: number, caret?: CaretState): boolean {
  const { start, end } = selectionFor(control);
  const from = Math.min(anchor, focus), to = Math.max(anchor, focus);
  if (from !== start || to !== end) endHistoryGroup(control);
  setTextSelection(control, from, to, focus < anchor ? "backward" : "forward", false, false, caret);
  return from !== to && (from !== start || to !== end);
}

/** Queues a task on the document's event loop, or a timer or microtask outside the engine. */
export function queueDocumentTask(document: Document, task: () => void): void {
  const host = documents.get(document)!.bindings;
  if (host !== undefined) host.postTask(task);
  else {
    type Timers = { setTimeout?: (callback: () => void, delay: number) => void };
    const view = document.defaultView as Timers | null;
    const timers = view?.setTimeout ? view : globalThis as Timers;
    if (timers.setTimeout) timers.setTimeout(task, 0);
    else Promise.resolve().then(task);
  }
}

export function selectRange(element: TextControl, start: number, end: number, direction?: string): void {
  if (implementsNode(element, HTMLInputElement) && !selectionTypes.has(element.type)) {
    fail("InvalidStateError", "The input type does not support selection");
  }
  byScript(() => setTextSelection(element, start >>> 0, end >>> 0, direction));
}

function selectAll(element: TextControl): void {
  if (!textControl(element)) return;
  element.focus();
  byScript(() => setTextSelection(element, 0, textOf(element).length));
}

function moveCaret(element: TextControl, value: string): void {
  setTextSelection(element, value.length, value.length, undefined, false);
}

const inputTypes = new Set("button checkbox color date datetime-local email file hidden image month number password radio range reset search submit tel text time url week".split(" "));
const attrValueTypes = new Set(["button", "hidden", "image", "reset", "submit", "checkbox", "radio"]);

const shownText: unique symbol = sharedSymbol("document.shownText") as typeof shownText;
/** The text a field shows, which its caret counts in. */
export function textOf(control: TextControl): string {
  return implementsNode(control, HTMLInputElement) ? control[shownText] : control.value;
}

const userValue: unique symbol = sharedSymbol("document.userValue") as typeof userValue;
const userChecked: unique symbol = sharedSymbol("document.userChecked") as typeof userChecked;
const cloneInput: unique symbol = sharedSymbol("document.cloneInput") as typeof cloneInput;
const copiedInputState: unique symbol = sharedSymbol("document.copiedInputState") as typeof copiedInputState;
export const resetControl: unique symbol = sharedSymbol("document.resetControl") as typeof resetControl;
const openFile: unique symbol = sharedSymbol("document.openFile") as typeof openFile;
const takeFiles: unique symbol = sharedSymbol("document.takeFiles") as typeof takeFiles;

export class HTMLInputElement extends HTMLElement {
  #value: string | null = null;
  #checked: boolean | null = null;
  #indeterminate = false;
  #files: FileList | null = null;
  #entries: readonly FileSystemEntry[] = [];
  #fileDialogPending = false;

  declare name: string;
  declare disabled: boolean;
  declare readOnly: boolean;
  declare accept: string;
  declare multiple: boolean;
  declare webkitdirectory: boolean;

  get form(): HTMLFormElement | null { return formFor(this); }

  get type(): string {
    const type = lowerAscii(this.getAttribute("type") ?? "text");
    return inputTypes.has(type) ? type : "text";
  }
  set type(value: string) { reflectAttribute(this, "type", String(value)); }

  get value(): string {
    const type = this.type;
    if (attrValueTypes.has(type)) return this.getAttribute("value") ?? (type === "radio" || type === "checkbox" ? "on" : "");
    if (type === "file") {
      const file = this.files?.item(0);
      return file == null ? "" : "C:\\fakepath\\" + file.name;
    }
    // A number typed up to its decimal point is the one before it.
    const text = type === "number" && this.#value !== null ? this.#value.replace(/\.$/, "") : this.#value;
    return this.#sanitize(text ?? this.defaultValue);
  }

  /** What the field shows, which in a number field need not be a number yet. */
  get [shownText](): string { return this.type === "number" ? this.#value ?? this.value : this.value; }

  set value(value: string) {
    value = value === null ? "" : String(value);
    const type = this.type;
    if (attrValueTypes.has(type)) { reflectAttribute(this, "value", value); return; }
    if (type === "file") {
      if (value !== "") fail("InvalidStateError", "File value can only be cleared");
      this.#files = null;
      this.#entries = [];
      syncControl(this, "set");
      writeValue(this, "");
      formHooks.changed(this, false);
      return;
    }
    if (byScript(() => this[userValue](type === "number" ? this.#sanitize(value) : value))) editingHistory.delete(this);
    // Fields that make up no value yet lose what they have.
    else if (this.#value === "" && isDateType(type)) syncControl(this, "set");
    formHooks.changed(this, false);
  }

  get files(): FileList | null { return this.type === "file" ? this.#files ??= fileList() : null; }
  set files(files: FileList | null) {
    if (files !== null && !(files instanceof FileList)) throw new TypeError("Expected a FileList");
    if (this.type === "file" && files !== null) {
      this.#files = files;
      syncControl(this, "set");
      writeValue(this, textOf(this));
    }
    formHooks.changed(this);
  }

  async [openFile](open: NonNullable<PlatformActions["open"]>): Promise<void> {
    if (this.#fileDialogPending) return;
    this.#fileDialogPending = true;
    try {
      const accept = this.accept.split(",").map(type => type.trim()).filter(Boolean);
      const multiple = this.multiple;
      const result = await open(accept, multiple, this.webkitdirectory);
      if (this.type === "file") await this[takeFiles](result ?? []);
    } finally {
      this.#fileDialogPending = false;
    }
  }

  /** What was dropped, for an input that takes files. */
  get webkitEntries(): readonly FileSystemEntry[] { return this.type === "file" ? this.#entries : Object.freeze([]); }

  async [takeFiles](chosen: readonly DOMFile[], entries: readonly FileSystemEntry[] = [], time?: number): Promise<void> {
    let files = this.multiple ? [...chosen] : chosen.slice(0, 1);
    if (this.webkitdirectory && chosen.length !== 0) {
      const below = await documents.get(this.ownerDocument)!.platform?.filesBelow?.(chosen[0]) ?? null;
      if (this.type !== "file") return;
      [files, entries, time] = [below ?? [], [], undefined];
      if (below === null) return this.#cancelled();
    } else if (files.length === 0 || files.length === this.files!.length && files.every((file, i) => sameFile(blobData(file), blobData(this.files![i])))) {
      return this.#cancelled(time);
    }
    this.#files = fileList(files);
    this.#entries = Object.freeze([...entries]);
    syncControl(this, "set");
    writeValue(this, textOf(this));
    formHooks.touched(this, true);
    dispatchTrustedEvent(this, new Event("input", { bubbles: true, composed: true }), time);
    dispatchTrustedEvent(this, new Event("change", { bubbles: true }), time);
  }

  /** As in Chromium, choosing the same files again counts as choosing none. */
  #cancelled(time?: number): void { dispatchTrustedEvent(this, new Event("cancel", { bubbles: true }), time); }

  [userValue](value: string, preview = false): boolean {
    const previous = this[shownText];
    this.#value = this.type === "number" ? value : this.#sanitize(value);
    if (previous === this[shownText]) return false;
    formHooks.changed(this);
    if (!preview) {
      syncControl(this, "set");
      writeControlValue(this);
      moveCaret(this, this[shownText]);
    }
    return true;
  }

  #sanitize(value: string): string {
    switch (this.type) {
      case "number":
        return /^-?(?:\d+(?:\.\d+)?|\.\d+)(?:[eE][+-]?\d+)?$/.test(value) && Number.isFinite(Number(value)) ? value : "";
      case "range": {
        const min = numericAttribute(this, "min") ?? 0;
        const max = Math.max(min, numericAttribute(this, "max") ?? 100);
        const number = htmlNumber(value) ?? (min / 2 + max / 2);
        return String(alignedInputNumber(this, number, 0));
      }
      case "color": return /^#[0-9a-f]{6}$/i.test(value) ? lowerAscii(value) : "#000000";
      case "email":
      case "url": return value.replace(/[\r\n]/g, "").trim();
      default: return sanitizeDate(this.type, value) ?? value.replace(/[\r\n]/g, "");
    }
  }

  get defaultValue(): string { return this.getAttribute("value") ?? ""; }
  set defaultValue(value: string) { reflectAttribute(this, "value", String(value)); }

  get checked(): boolean { return this.#checked ?? this.defaultChecked; }
  set checked(value: boolean) { this[userChecked](Boolean(value)); }

  [userChecked](value: boolean): void {
    const previous = this.checked;
    this.#checked = value;
    if (previous !== this.checked) {
      stateOn(this, ElementState.Checked, this.checked);
      formHooks.changed(this);
    }
    this.syncRadioGroup();
  }

  get defaultChecked(): boolean { return this.hasAttribute("checked"); }
  set defaultChecked(value: boolean) { reflectAttribute(this, "checked", Boolean(value)); }

  get indeterminate(): boolean { return this.#indeterminate; }
  set indeterminate(value: boolean) {
    this.#indeterminate = Boolean(value);
    stateOn(this, ElementState.Indeterminate, this.#indeterminate);
  }

  [cloneInput](copy: HTMLInputElement): void {
    // The copy can belong to a different realm's HTMLInputElement class.
    copy[copiedInputState](this.#value, this.#checked);
  }

  [copiedInputState](value: string | null, checked: boolean | null): void {
    this.#value = value;
    this.#checked = checked;
    syncControl(this, "set");
    if (value !== null) writeValue(this, textOf(this));
    if (checked !== null) stateOn(this, ElementState.Checked, this.checked);
  }

  [resetControl](): void {
    this.#value = null;
    this.#checked = null;
    this.#files = null;
    syncControl(this, "set");
    writeValue(this, textOf(this));
    stateOn(this, ElementState.Checked, this.checked);
    this.syncRadioGroup();
    formHooks.changed(this, false);
    formHooks.touched(this, false);
  }

  *radioGroup(): IterableIterator<HTMLInputElement> {
    if (this.type !== "radio" || this.name === "") return;
    const form = this.form;
    for (const sibling of knownDescendants(this.getRootNode())) {
      if (sibling !== this && implementsNode(sibling, HTMLInputElement) && sibling.type === "radio" &&
          sibling.name === this.name && sibling.form === form) yield sibling;
    }
  }

  syncRadioGroup(): void {
    if (!this.checked) return;
    for (const sibling of this.radioGroup()) {
      if (sibling.checked) {
        sibling.#checked = false;
        stateOn(sibling, ElementState.Checked, false);
      }
    }
  }

  override [attributeChanged](name: string, oldValue: string | null = null): void {
    super[attributeChanged](name);
    if (name === "type" && this.type !== "file") this.#files = null;
    if (name === "checked" && this.#checked === null) {
      stateOn(this, ElementState.Checked, this.checked);
      this.syncRadioGroup();
    } else if (name === "value" && this.#value === null || name === "type") {
      if (name === "type" && oldValue !== null && attrValueTypes.has(oldValue) && !attrValueTypes.has(this.type)) this.#value = null;
      writeValue(this, textOf(this));
      this.syncRadioGroup();
    } else if (name === "name" || name === "form") {
      this.syncRadioGroup();
    }
    syncControl(this, name);
  }

  get selectionStart(): number | null { return selectionTypes.has(this.type) ? selectionFor(this).start : null; }
  set selectionStart(value: number | null) {
    const start = (value ?? 0) >>> 0;
    this.setSelectionRange(start, Math.max(start, this.selectionEnd ?? 0), this.selectionDirection ?? undefined);
  }
  get selectionEnd(): number | null { return selectionTypes.has(this.type) ? selectionFor(this).end : null; }
  set selectionEnd(value: number | null) { this.setSelectionRange(this.selectionStart ?? 0, value ?? 0, this.selectionDirection ?? undefined); }
  get selectionDirection(): string | null { return selectionTypes.has(this.type) ? selectionFor(this).direction : null; }
  set selectionDirection(value: string | null) { this.setSelectionRange(this.selectionStart ?? 0, this.selectionEnd ?? 0, value ?? ""); }
  setSelectionRange(start: number, end: number, direction?: string): void {
    if (arguments.length < 2) throw new TypeError("setSelectionRange requires start and end");
    selectRange(this, start, end, direction);
  }
  select(): void { selectAll(this); }
}
reflect(HTMLInputElement.prototype, {
  name: "name", placeholder: "placeholder", min: "min", max: "max", step: "step", accept: "accept", autocomplete: "autocomplete", pattern: "pattern",
});
reflect(HTMLInputElement.prototype, { disabled: "disabled", readOnly: "readonly", required: "required", multiple: "multiple", webkitdirectory: "webkitdirectory", autofocus: "autofocus" }, true);

export class HTMLTextAreaElement extends HTMLElement {
  #value: string | null = null;
  declare name: string;
  declare disabled: boolean;
  declare readOnly: boolean;
  get form(): HTMLFormElement | null { return formFor(this); }
  get type(): string { return "textarea"; }
  get value(): string { return this.#value ?? this.defaultValue.replace(/\r\n?/g, "\n"); }
  set value(value: string) {
    if (byScript(() => this[userValue](String(value ?? "")))) editingHistory.delete(this);
    formHooks.changed(this, false);
  }

  [userValue](value: string, preview = false): boolean {
    const previous = this.value;
    this.#value = value.replace(/\r\n?/g, "\n");
    if (previous === this.value) return false;
    formHooks.changed(this);
    if (!preview) {
      writeControlValue(this);
      moveCaret(this, this.value);
    }
    return true;
  }

  get defaultValue(): string { return this.textContent ?? ""; }
  set defaultValue(value: string) { this.textContent = String(value); }
  get selectionStart(): number { return selectionFor(this).start; }
  set selectionStart(value: number) {
    const start = value >>> 0;
    this.setSelectionRange(start, Math.max(start, this.selectionEnd), this.selectionDirection);
  }
  get selectionEnd(): number { return selectionFor(this).end; }
  set selectionEnd(value: number) { this.setSelectionRange(this.selectionStart, value, this.selectionDirection); }
  get selectionDirection(): string { return selectionFor(this).direction; }
  set selectionDirection(value: string) { this.setSelectionRange(this.selectionStart, this.selectionEnd, value); }
  setSelectionRange(start: number, end: number, direction?: string): void {
    if (arguments.length < 2) throw new TypeError("setSelectionRange requires start and end");
    selectRange(this, start, end, direction);
  }
  select(): void { selectAll(this); }
  [resetControl](): void {
    this.#value = null;
    writeValue(this, textOf(this));
    formHooks.changed(this, false);
    formHooks.touched(this, false);
  }
}
reflect(HTMLTextAreaElement.prototype, { name: "name", placeholder: "placeholder", wrap: "wrap", autocomplete: "autocomplete" });
reflect(HTMLTextAreaElement.prototype, { disabled: "disabled", readOnly: "readonly", required: "required", autofocus: "autofocus" }, true);

/** Whether the engine runs on Windows. The parts of the page's first inputs ask before the platform is there. */
export function onWindows(document: Document): boolean { return documents.get(document)!.bindings?.os === "windows"; }

function selectFor(option: HTMLOptionElement): HTMLSelectElement | null {
  const parent = option.parentElement;
  return implementsNode(parent, HTMLSelectElement) ? parent :
    parent?.localName === "optgroup" && implementsNode(parent.parentElement, HTMLSelectElement) ? parent.parentElement : null;
}

export const selectionState: unique symbol = sharedSymbol("document.selectionState") as typeof selectionState;
export const chooseOption: unique symbol = sharedSymbol("document.chooseOption") as typeof chooseOption;
const resetOption: unique symbol = sharedSymbol("document.resetOption") as typeof resetOption;

export class HTMLOptionElement extends HTMLElement {
  #selected: boolean | null = null;
  /** A script or the user selected it, so its attribute no longer does. */
  #dirty = false;
  declare disabled: boolean;

  get form(): HTMLFormElement | null { return selectFor(this)?.form ?? null; }
  get index(): number {
    const select = selectFor(this);
    return select === null ? 0 : optionsIn(select).indexOf(this);
  }
  get value(): string { return this.getAttribute("value") ?? this.text; }
  set value(value: string) { this.setAttribute("value", value); }
  get text(): string { return (this.textContent ?? "").replace(/[\t\n\f\r ]+/g, " ").trim(); }
  set text(value: string) { this.textContent = String(value); }
  get label(): string { return this.getAttribute("label") ?? this.text; }
  set label(value: string) { this.setAttribute("label", value); }
  get defaultSelected(): boolean { return this.hasAttribute("selected"); }
  set defaultSelected(value: boolean) { this.toggleAttribute("selected", Boolean(value)); }
  get selected(): boolean { return this.#selected ?? this.defaultSelected; }
  set selected(value: boolean) {
    const before = this.selected;
    this[selectionState](Boolean(value), true);
    this.#tellSelect(before !== this.selected);
  }

  #tellSelect(changed: boolean): void {
    const select = selectFor(this);
    if (select === null) return;
    select.updateSelection(this.selected ? this : undefined);
    if (changed && isListBox(select)) selectedInListBox(select, this.selected ? this : null, !select.multiple);
  }

  [selectionState](selected: boolean, dirty = false): void {
    const previous = this.selected;
    this.#selected = selected;
    if (dirty) this.#dirty = true;
    if (previous === selected) return;
    stateOn(this, ElementState.Selected, selected);
    const select = selectFor(this);
    if (select !== null) formHooks.changed(select);
  }

  [resetOption](): void {
    this.#selected = null;
    this.#dirty = false;
    stateOn(this, ElementState.Selected, this.selected);
  }

  override [attributeChanged](name: string, oldValue?: string | null): void {
    super[attributeChanged](name);
    if (name === "selected" && !this.#dirty) {
      const before = this.#selected ?? oldValue != null;
      this.#selected = null;
      stateOn(this, ElementState.Selected, this.selected);
      this.#tellSelect(before !== this.selected);
    }
    if (name === "disabled") {
      const select = selectFor(this);
      if (select !== null && select.selectedIndex < 0) select.updateSelection();
    }
  }
}
reflect(HTMLOptionElement.prototype, { disabled: "disabled" }, true);

const optionLists = new WeakMap<HTMLSelectElement, { version: number; options: HTMLOptionElement[] }>();
/** The options of a select. Each step through its collection asks for all of them. */
function optionsIn(select: HTMLSelectElement): readonly HTMLOptionElement[] {
  const known = optionLists.get(select);
  if (known?.version === matchVersion) return known.options;
  const options: HTMLOptionElement[] = [];
  for (const child of childrenOf(select)) {
    if (implementsNode(child, HTMLOptionElement)) options.push(child);
    else if (implementsNode(child, Element) && child.localName === "optgroup") {
      for (const option of childrenOf(child)) if (implementsNode(option, HTMLOptionElement)) options.push(option);
    }
  }
  optionLists.set(select, { version: matchVersion, options });
  return options;
}

const optionsToken = Symbol("HTMLOptionsCollection constructor");
const selectOf = new WeakMap<object, HTMLSelectElement>();

export class HTMLOptionsCollection extends HTMLCollection<HTMLOptionElement> {
  constructor(token: symbol, select: HTMLSelectElement) {
    if (token !== optionsToken) throw new TypeError("Illegal constructor");
    super(() => optionsIn(select), undefined, (index, value) => {
      if (value === null || value === undefined) { this.remove(index); return; }
      if (!implementsNode(value, HTMLOptionElement)) throw new TypeError("parameter 2 is not of type 'HTMLOptionElement'.");
      const old = this.item(index);
      if (old !== null) { old.parentNode!.replaceChild(value, old); return; }
      this.length = index;
      select.appendChild(value);
    });
    selectOf.set(this, select);
  }
  override get length(): number { return super.length; }
  override set length(value: number) {
    const length = Number(value) >>> 0, now = this.length;
    // As in Chromium, a list does not grow by more than this.
    if (length > now && length > 100_000) return;
    const select = selectOf.get(this)!;
    if (length < now) for (const option of [...this].slice(length)) option.remove();
    else if (length > now) select.append(...Array.from({ length: length - now }, () => select.ownerDocument.createElement("option")));
  }
  get selectedIndex(): number { return selectOf.get(this)!.selectedIndex; }
  set selectedIndex(value: number) { selectOf.get(this)!.selectedIndex = value; }
  add(element: HTMLElement, before: HTMLElement | number | null = null): void {
    if (!implementsNode(element, HTMLElement) || element.localName !== "option" && element.localName !== "optgroup") {
      throw new TypeError("The provided value is not of type '(HTMLOptGroupElement or HTMLOptionElement)'.");
    }
    // As in Chromium, only an index can lead into a group.
    const at = implementsNode(before, Node) || before === null ? null : this.item(Number(before) | 0);
    if (at === null) selectOf.get(this)!.insertBefore(element, implementsNode(before, Node) ? before : null);
    else at.parentNode!.insertBefore(element, at);
  }
  remove(index: number): void {
    if (arguments.length === 0) throw new TypeError("remove requires an index");
    index = Number(index) | 0;
    if (index >= 0) this.item(index)?.remove();
  }
}

/** Tells the page that the user selected other options. */
export function dispatchChange(select: HTMLSelectElement, input: boolean, time?: number): void {
  formHooks.changed(select);
  formHooks.touched(select, true);
  if (input) dispatchTrustedEvent(select, new Event("input", { bubbles: true, composed: true }), time);
  dispatchTrustedEvent(select, new Event("change", { bubbles: true }), time);
}

export class HTMLSelectElement extends HTMLElement {
  #options?: HTMLOptionsCollection;
  #selected?: HTMLCollection<HTMLOptionElement>;
  /** The option that was selected when the options were last looked through, or null for none. */
  #chosen?: HTMLOptionElement | null;
  declare name: string;
  declare disabled: boolean;
  declare multiple: boolean;

  get form(): HTMLFormElement | null { return formFor(this); }
  get options(): HTMLOptionsCollection { return this.#options ??= new HTMLOptionsCollection(optionsToken, this); }
  get selectedOptions(): HTMLCollection<HTMLOptionElement> {
    return this.#selected ??= new HTMLCollection(() => optionsIn(this).filter(option => option.selected));
  }
  get length(): number { return this.options.length; }
  set length(value: number) { this.options.length = value; }
  item(index: number): HTMLOptionElement | null { return this.options.item(index); }
  namedItem(name: string): HTMLOptionElement | null { return this.options.namedItem(name); }
  add(element: HTMLElement, before?: HTMLElement | number | null): void { this.options.add(element, before); }
  /** Without an index this is the remove() of every element. */
  override remove(index?: number): void {
    if (arguments.length === 0) super.remove();
    else this.options.remove(index!);
  }
  get type(): string { return this.multiple ? "select-multiple" : "select-one"; }
  get size(): number { return Math.max(0, Number.parseInt(this.getAttribute("size") ?? "", 10) | 0); }
  set size(value: number) { this.setAttribute("size", String(value >>> 0)); }

  get selectedIndex(): number { return optionsIn(this).findIndex(option => option.selected); }
  set selectedIndex(value: number) {
    const target = optionsIn(this)[value | 0] ?? null;
    for (const option of optionsIn(this)) option[selectionState](option === target, option === target);
    if (isListBox(this)) selectedInListBox(this, target, true);
    else writeValue(this, target?.value ?? "");
  }

  get value(): string { return optionsIn(this).find(option => option.selected)?.value ?? ""; }
  set value(value: string) {
    value = String(value);
    this.selectedIndex = optionsIn(this).findIndex(option => option.value === value);
  }

  /** An option, or something in one, came or went. As long as the one that is selected stays, no other becomes it. */
  childChanged(child: Node, inserted: boolean): void {
    const stays = this.#chosen === null ? this.size > 1 && !this.multiple : this.#chosen?.selected === true && selectFor(this.#chosen) === this;
    const comes = inserted && implementsNode(child, HTMLOptionElement) && child.selected ? child : undefined;
    if (stays && nodeState(child).type !== TEXT && !(implementsNode(child, HTMLOptionElement) && (!child.selected || child === this.#chosen)) || !stays) this.updateSelection(comes);
    else formHooks.changed(this);
    listBoxStops(this);
    if (!inserted || !isListBox(this)) return;
    const options = implementsNode(child, HTMLOptionElement) ? [child] : implementsNode(child, Element) && child.localName === "optgroup" ? childrenOf(child) : [];
    for (const option of options) if (implementsNode(option, HTMLOptionElement) && option.selected) selectedInListBox(this, option, !this.multiple);
  }

  /** It came with all of its options. */
  parsed(): void {
    this.updateSelection();
    if (isListBox(this) && this.selectedIndex >= 0) selectedInListBox(this, null, false);
  }

  updateSelection(preferred?: HTMLOptionElement): void {
    formHooks.changed(this);
    if (this.multiple) return;
    const options = optionsIn(this);
    const selected = preferred ?? options.findLast(option => option.selected);
    const target = selected ?? (this.size <= 1 ? options.find(option => !option.disabled && !(option.parentElement !== this && option.parentElement!.hasAttribute("disabled"))) : undefined);
    this.#chosen = target ?? null;
    for (const option of options) if (option.selected !== (option === target)) option[selectionState](option === target);
  }

  /** Selects what the user chose, and tells the page if that is another option. */
  [chooseOption](option: HTMLOptionElement, time?: number): boolean {
    if (option.selected) return false;
    for (const each of optionsIn(this)) each[selectionState](each === option, each === option);
    writeValue(this, option.value);
    dispatchChange(this, true, time);
    return true;
  }

  showPicker(): void {
    const prefix = "Failed to execute 'showPicker' on 'HTMLSelectElement': showPicker() ";
    if (disabledControl(this)) fail("InvalidStateError", prefix + "cannot be used on immutable controls.");
    if (!this.isConnected || !hasBoxes(this)) fail("NotSupportedError", prefix + "requires the select is rendered.");
    if (!consumeUserActivation(this.ownerDocument)) fail("NotAllowedError", prefix + "requires user activation.");
    openList(this);
  }

  override [attributeChanged](name: string, _oldValue?: string | null): void {
    super[attributeChanged](name);
    // Of several selected options the first stays, when only one can.
    if (name === "size" || name === "multiple") {
      endListBox(this);
      this.updateSelection(this.options.item(this.selectedIndex) ?? undefined);
    }
  }

  [resetControl](): void {
    for (const option of optionsIn(this)) option[resetOption]();
    this.updateSelection();
    writeValue(this, this.value);
    formHooks.changed(this);
    formHooks.touched(this, false);
  }
}
reflect(HTMLSelectElement.prototype, { name: "name", autocomplete: "autocomplete" });
reflect(HTMLSelectElement.prototype, { disabled: "disabled", multiple: "multiple", required: "required", autofocus: "autofocus" }, true);

function leaveModal(dialog: HTMLDialogElement): void {
  const stack = documents.find(dialog.ownerDocument)?.modalDialogs;
  if (!stack) return;
  const index = stack.indexOf(dialog);
  if (index < 0) return;
  stack.splice(index, 1);
  stateOn(dialog, ElementState.Modal | ElementState.TopmostModal, false);
  const top = stack.at(-1);
  if (index === stack.length && top) stateOn(top, ElementState.TopmostModal, true);
}

export function dismissModal(document: Document, time: number): boolean {
  const top = documents.find(document)?.modalDialogs?.at(-1);
  if (!top?.open || top.getAttribute("closedby") === "none") return false;
  if (dispatchTrustedEvent(top, new Event("cancel", { cancelable: true }), time)) top.close();
  return true;
}

export class HTMLDialogElement extends HTMLElement {
  declare open: boolean;
  returnValue = "";
  #previous: Element | null = null;

  #show(modal: boolean): void {
    const state = documents.get(this.ownerDocument)!;
    if (this.open) {
      if (!!state.modalDialogs?.includes(this) !== modal) fail("InvalidStateError", "The dialog is already open");
      return;
    }
    if (modal && !this.isConnected) fail("InvalidStateError", "A modal dialog must be connected");
    popoverHooks.dialogOpening(this, modal);
    this.#previous = focusedElement(this.ownerDocument);
    this.open = true;
    if (modal) {
      const stack = state.modalDialogs ??= [];
      leaveModal(this);
      const previous = stack.at(-1);
      if (previous) stateOn(previous, ElementState.TopmostModal, false);
      stack.push(this);
      stateOn(this, ElementState.Modal | ElementState.TopmostModal, true);
    }
    const candidates = flatTreeOrder(this).filter((node): node is HTMLElement =>
      implementsNode(node, HTMLElement) && focusable(node));
    (this.hasAttribute("autofocus") ? this : candidates.find(n => n.hasAttribute("autofocus")) ?? candidates[0] ?? this).focus();
  }

  show(): void { this.#show(false); }
  showModal(): void { this.#show(true); }
  close(value?: string): void {
    if (!this.open) return;
    const active = focusedElement(this.ownerDocument);
    const restore = active && flatTreeContains(this, active);
    leaveModal(this);
    this.open = false;
    if (value !== undefined) this.returnValue = String(value);
    if (restore && implementsNode(this.#previous, HTMLElement)) this.#previous.focus();
    this.#previous = null;
    queueDocumentTask(this.ownerDocument, () => dispatchTrustedEvent(this, new Event("close")));
  }

}
reflect(HTMLDialogElement.prototype, { open: "open" }, true);

export class HTMLButtonElement extends HTMLElement {
  declare disabled: boolean;
  get form(): HTMLFormElement | null { return formFor(this); }
  get type(): string {
    const type = lowerAscii(this.getAttribute("type") ?? "");
    return type === "button" || type === "reset" ? type : "submit";
  }
  set type(value: string) { this.setAttribute("type", value); }
}
reflect(HTMLButtonElement.prototype, { name: "name", value: "value" });
reflect(HTMLButtonElement.prototype, { disabled: "disabled", autofocus: "autofocus" }, true);

/** The elements that a form lists, beside form-associated custom elements. */
const listedNames = new Set(["input", "textarea", "select", "button", "output", "fieldset", "object"]);
function listed(node: Node): node is HTMLElement {
  return implementsNode(node, HTMLElement) && (listedNames.has(node.localName) || isFormAssociated(node));
}

/** The controls of a form, or those inside a fieldset. */
export function formControls(owner: HTMLElement): HTMLElement[] {
  const form = implementsNode(owner, HTMLFormElement);
  return [...knownDescendants(form ? owner.getRootNode() : owner)].filter((node): node is HTMLElement =>
    listed(node) && (!form || formFor(node) === owner));
}

export class RadioNodeList extends NodeList<HTMLElement> {
  get value(): string {
    for (const item of this) if (implementsNode(item, HTMLInputElement) && item.type === "radio" && item.checked) return item.value;
    return "";
  }
  set value(value: string) {
    value = String(value);
    for (const item of this) if (implementsNode(item, HTMLInputElement) && item.type === "radio" && item.value === value) {
      item.checked = true;
      return;
    }
  }
}

export class HTMLFormControlsCollection extends HTMLCollection<HTMLElement, HTMLElement | RadioNodeList> {
  constructor(token: symbol, form: HTMLFormElement) {
    if (token !== formControlsToken) throw new TypeError("Illegal constructor");
    const controls = () => formControls(form).filter(
      control => !(implementsNode(control, HTMLInputElement) && control.type === "image"));
    super(controls, name => {
      const matches = () => controls().filter(control => control.id === name || getFormName(control) === name);
      const entries = name ? matches() : [];
      return entries.length > 1 ? new RadioNodeList(matches) : entries[0];
    });
  }
}

const formControlsToken = Symbol("HTMLFormControlsCollection constructor");
const formCollections = new WeakMap<HTMLFormElement, HTMLFormControlsCollection>();
function formElements(form: HTMLFormElement): HTMLFormControlsCollection {
  let list = formCollections.get(form);
  if (list === undefined) {
    list = new HTMLFormControlsCollection(formControlsToken, form);
    formCollections.set(form, list);
  }
  return list;
}

function getFormName(control: HTMLElement): string { return control.getAttribute("name") ?? ""; }

export function formDataEntries(form: HTMLFormElement, submitter: HTMLInputElement | HTMLButtonElement | null,
                                emptyFile: () => DOMFile): [string, string | DOMFile][] {
  if (submitter !== null) {
    if (!isSubmitter(submitter)) throw new TypeError("Expected a submit button");
    if (submitter.form !== form) fail("NotFoundError", "The submitter belongs to a different form");
  }
  const entries: [string, string | DOMFile][] = [];
  for (const control of formControls(form)) {
    if (disabledControl(control)) continue;
    if (isFormAssociated(control)) entries.push(...formHooks.entries(control));
    const name = getFormName(control);
    if (implementsNode(control, HTMLInputElement) && control.type === "image") {
      if (control === submitter) entries.push([name ? name + ".x" : "x", "0"], [name ? name + ".y" : "y", "0"]);
      continue;
    }
    if (name === "") continue;
    if (control.localName === "button") {
      if (control === submitter) entries.push([name, control.getAttribute("value") ?? ""]);
    } else if (implementsNode(control, HTMLInputElement)) {
      if (["button", "reset", "submit"].includes(control.type) && control !== submitter) continue;
      if (["checkbox", "radio"].includes(control.type) && !control.checked) continue;
      if (control.type === "file") {
        const files = control.files!;
        if (files.length === 0) entries.push([name, emptyFile()]);
        else for (const file of files) entries.push([name, file]);
      } else entries.push([name, control.value]);
    } else if (implementsNode(control, HTMLSelectElement)) {
      for (const option of control.options) {
        if (option.selected && !option.disabled &&
            !(option.parentElement?.localName === "optgroup" && option.parentElement.hasAttribute("disabled"))) {
          entries.push([name, option.value]);
        }
      }
    } else if (implementsNode(control, HTMLTextAreaElement)) entries.push([name, control.value]);
  }
  return entries;
}

export class HTMLFormElement extends HTMLElement {
  constructor(localName: string, namespace: string | null, id: number, owner: Document, prefix?: string | null) {
    super(localName, namespace, id, owner, prefix, (node, name) => formElements(node as HTMLFormElement).namedItem(name));
  }
  get elements(): HTMLFormControlsCollection { return formElements(this); }
  get length(): number { return formElements(this).length; }

  /** Submits without a check and without an event. */
  submit(): void { sendForm(this, null); }

  requestSubmit(submitter?: HTMLButtonElement | HTMLInputElement): void {
    if (submitter !== undefined) {
      if (!isSubmitter(submitter)) throw new TypeError("Expected a submit button");
      if (submitter.form !== this) fail("NotFoundError", "The submitter belongs to a different form");
    }
    submitForm(this, submitter ?? null);
  }

  reset(): void {
    if (!dispatchTrustedEvent(this, new Event("reset", { bubbles: true, cancelable: true }))) return;
    withCEReactions(() => {
      for (const control of formControls(this)) {
        if (isFormAssociated(control)) associationHooks.reset(control);
        else (control as { [resetControl]?(): void })[resetControl]?.();
      }
    });
  }

  get method(): string {
    const method = lowerAscii(this.getAttribute("method") ?? "");
    return method === "post" || method === "dialog" ? method : "get";
  }
  set method(value: string) { this.setAttribute("method", value); }
}
reflect(HTMLFormElement.prototype, { name: "name", target: "target", action: "action" });

export class HTMLLabelElement extends HTMLElement {
  declare htmlFor: string;

  get control(): HTMLElement | null {
    const explicit = this.getAttribute("for");
    const root = this.getRootNode();
    if (explicit !== null) {
      const control = byId(root, explicit);
      return control !== null && labelable(control) ? control : null;
    }
    for (const descendant of knownDescendants(this)) {
      if (implementsNode(descendant, Element) && labelable(descendant)) return descendant;
    }
    return null;
  }

  get form(): HTMLFormElement | null {
    const control = this.control;
    return control === null ? null : formFor(control);
  }
}
reflect(HTMLLabelElement.prototype, { htmlFor: "for" });

export function labelable(element: Element): element is HTMLElement {
  return formControl(element) ? !(implementsNode(element, HTMLInputElement) && element.type === "hidden") :
    implementsNode(element, HTMLElement) && (["meter", "output", "progress"].includes(element.localName) || isFormAssociated(element));
}

function isSubmitter(element: unknown): element is HTMLButtonElement | HTMLInputElement {
  return implementsNode(element, HTMLButtonElement) && element.type === "submit" ||
    implementsNode(element, HTMLInputElement) && (element.type === "submit" || element.type === "image");
}

function submitForm(form: HTMLFormElement, submitter: HTMLElement | null, time?: number): void {
  if (!form.isConnected || !formHooks.canSubmit(form, submitter)) return;
  if (dispatchTrustedEvent(form, new SubmitEvent("submit", { bubbles: true, cancelable: true, submitter }), time)) sendForm(form, submitter);
}

/** What a submission does that the page did not take on. Nothing goes to a server from here, so only a dialog closes. */
function sendForm(form: HTMLFormElement, submitter: HTMLElement | null): void {
  const method = submitter?.hasAttribute("formmethod") ? lowerAscii(submitter.getAttribute("formmethod")!) : form.method;
  if (!form.isConnected || method !== "dialog") return;
  let dialog = form.parentElement;
  while (dialog !== null && !implementsNode(dialog, HTMLDialogElement)) dialog = dialog.parentElement;
  if (dialog?.open) dialog.close(submitter === null ? "" : submitter.getAttribute("value") ?? undefined);
}

function toggling(input: HTMLInputElement, event: MouseEvent): (canceled: boolean) => void {
  const radio = input.type === "radio";
  const checked = input.checked;
  const indeterminate = input.indeterminate;
  const previous = radio ? [...input.radioGroup()].find(node => node.checked) : undefined;
  if (!radio || !checked) input[userChecked](radio || !checked);
  if (!radio && indeterminate) input.indeterminate = false;
  return canceled => {
    if (canceled) {
      if (!radio || !checked) input[userChecked](checked);
      if (previous !== undefined && [...input.radioGroup()].includes(previous)) previous[userChecked](true);
      if (!radio && input.indeterminate !== indeterminate) input.indeterminate = indeterminate;
    } else if ((!radio || !checked) && input.isConnected) {
      formHooks.touched(input, true);
      dispatchTrustedEvent(input, new Event("input", { bubbles: true, composed: true }), event.timeStamp);
      dispatchTrustedEvent(input, new Event("change", { bubbles: true }), event.timeStamp);
    }
  };
}

export function detailsForSummary(element: Element): Element | null {
  if (element.localName !== "summary" || element.namespaceURI !== HTML_NAMESPACE) return null;
  const parent = element.parentElement;
  // The one that a <details> without a summary shows is in its shadow tree.
  if (parent?.localName === "slot") {
    const host = nodeState(rootOf(element)).host;
    return host !== undefined && (host as Element).localName === "details" ? host as Element : null;
  }
  return parent?.localName === "details" &&
    [...parent.children].find(child => child.namespaceURI === HTML_NAMESPACE && child.localName === "summary") === element ? parent : null;
}

function activation(element: HTMLElement, event: MouseEvent): ((canceled: boolean) => void) | undefined {
  if (disabledControl(element)) return () => {};
  const invoker = popoverHooks.invoker(element);
  if (invoker !== undefined) return invoker;
  if (implementsNode(element, HTMLInputElement) && (element.type === "checkbox" || element.type === "radio")) {
    return toggling(element, event);
  }
  const details = detailsForSummary(element);
  if (details) return canceled => {
    if (!canceled && detailsForSummary(element) === details) details.toggleAttribute("open");
  };
  const platform = documents.find(element.ownerDocument)?.platform;
  if (implementsNode(element, HTMLInputElement) && element.type === "file" && platform?.open !== undefined) {
    return canceled => { if (!canceled) pickFile(element); };
  }
  if (implementsNode(element, HTMLInputElement) && element.type === "color") {
    return canceled => { if (!canceled && hasTransientActivation(element.ownerDocument)) controlOf(element)?.open?.(element, event.timeStamp); };
  }
  if (implementsNode(element, HTMLAnchorElement) && element.hasAttribute("href")) {
    return canceled => {
      // A link in editable content is edited, not followed.
      if (canceled || !element.hasAttribute("href") || isEditable(element)) return;
      const url = element.href;
      const name = element.getAttribute("download");
      if (name !== null && url.startsWith("blob:")) platform?.save?.(url, name);
      else documents.get(element.ownerDocument)!.navigateLink?.(url, element.getAttribute("target") ?? "", element.getAttribute("rel") ?? "");
    };
  }
  if (isSubmitter(element)) {
    return canceled => { if (!canceled && element.form !== null) submitForm(element.form, element, event.timeStamp); };
  }
  if ((implementsNode(element, HTMLButtonElement) || implementsNode(element, HTMLInputElement)) && element.type === "reset") {
    return canceled => { if (!canceled) element.form?.reset(); };
  }
  if (implementsNode(element, HTMLLabelElement)) {
    const target = event.target;
    for (let child = implementsNode(target, Node) ? target : null; child !== null && child !== element; child = child.parentNode) {
      if (implementsNode(child, Element) && (labelable(child) || implementsNode(child, HTMLAnchorElement) ||
          child.hasAttribute("contenteditable"))) return undefined;
    }
    return canceled => {
      const control = element.control;
      if (canceled || control === null || disabledControl(control)) return;
      const document = element.ownerDocument;
      if (event.isTrusted && focusable(control)) focusFromPointer(document, control, event.timeStamp, false);
      const click = new PointerEvent("click", {
        bubbles: true, cancelable: true, composed: true, view: document.defaultView, pointerId: -1,
        detail: event.detail, clientX: event.clientX, clientY: event.clientY, button: event.button,
        ctrlKey: event.ctrlKey, shiftKey: event.shiftKey, altKey: event.altKey, metaKey: event.metaKey,
      });
      // A label click forwards activation to its control. For wrapped controls,
      // the interactive-descendant check above excludes a second forward.
      if (event.isTrusted) dispatchTrustedEvent(control, click, event.timeStamp);
      else control.dispatchEvent(click);
    };
  }
  return undefined;
}

/** Opens the dialog of the system for a file input. */
export function pickFile(input: HTMLInputElement): void {
  const platform = documents.find(input.ownerDocument)?.platform;
  if (platform?.open !== undefined) void input[openFile](platform.open).catch(platform.report);
}

/**
 * Writes what the user entered in the parts of an input, and returns what sends the events for it. A picker sends
 * `change` once it closes, and fields at once.
 */
export function writeByUser(input: HTMLInputElement, text: string, time?: number, final = true): () => void {
  if (!input[userValue](text)) {
    formHooks.changed(input);
    return () => {};
  }
  formHooks.touched(input, true);
  return () => {
    dispatchTrustedEvent(input, new Event("input", { bubbles: true, composed: true }), time);
    if (final && input.isConnected) dispatchTrustedEvent(input, new Event("change", { bubbles: true }), time);
  };
}

/** Has a field take one of the suggestions that the page has for it. */
export function chooseSuggestion(input: HTMLInputElement, text: string, time?: number): void {
  const tell = writeByUser(input, text, time);
  uncommitted.delete(input);
  editingHistory.delete(input);
  tell();
}

/** Gives a file input what was dropped on it. */
export function dropFiles(input: HTMLInputElement, files: readonly DOMFile[], entries: readonly (() => FileSystemEntry)[], time?: number): void {
  void input[takeFiles](files, entries.map(entry => entry()), time).catch(error => documents.get(input.ownerDocument)!.platform?.report(error));
}

function keyClick(element: HTMLElement, time: number): void {
  dispatchTrustedEvent(element, new PointerEvent("click", {
    bubbles: true, cancelable: true, composed: true, pointerId: -1, view: element.ownerDocument.defaultView,
  }), time);
}

/** Clicks the first submit button of a form, as Enter does. False if it has none. */
export function clickSubmitter(form: HTMLFormElement, time: number): boolean {
  const submitter = [...knownDescendants(form.getRootNode())].find((node): node is HTMLButtonElement | HTMLInputElement =>
    isSubmitter(node) && node.form === form);
  if (submitter !== undefined && !disabledControl(submitter)) keyClick(submitter, time);
  return submitter !== undefined;
}

function implicitSubmit(element: HTMLInputElement, time: number): void {
  const form = element.form;
  if (form === null) return;
  if (!clickSubmitter(form, time) && ![...knownDescendants(form.getRootNode())].some(node => implementsNode(node, HTMLInputElement) && node !== element &&
      node.form === form && (editableInputTypes.has(node.type) || isDateType(node.type)))) {
    submitForm(form, null, time);
  }
}

type Composition = {
  control: TextControl; start: number; end: number; value: string; committed: string;
  text: string; updated: boolean; preview: boolean;
  /** The field before the composition, for undo. */
  before: EditState;
};
const compositions = new WeakMap<Document, Composition>();

function writePreedit(control: TextControl, text: string, cursor: number): void {
  journalFor(control)?.record(Opcode.SetPreedit, nodeId(control), text, cursor);
}

function writeControlValue(control: TextControl): void {
  const composition = compositions.get(control.ownerDocument);
  if (composition?.control === control && textControl(control)) {
    if (composition.preview) writePreedit(control, "", 0);
    composition.preview = false;
    composition.committed = textOf(control);
  }
  writeValue(control, textOf(control));
}

function fireComposition(control: TextControl, type: string, data: string, time?: number): void {
  dispatchTrustedEvent(control, new CompositionEvent(type, {
    data, bubbles: true, cancelable: true, composed: true, view: control.ownerDocument.defaultView,
  }), time);
}

export function finishComposition(document: Document, time?: number): void {
  finishHostComposition(document, time);
  const current = compositions.get(document);
  if (current === undefined) return;
  compositions.delete(document);
  const { control } = current;
  if (current.updated && textControl(control)) {
    if (current.preview) writePreedit(control, "", 0);
    if (numberField(control) && textOf(control) === current.value) {
      const { start, end } = current;
      const taken = numericText(current.value, start, end, current.text);
      if (taken !== current.text) {
        replaceText(control, start, end, taken);
        setTextSelection(control, start + taken.length, start + taken.length, undefined, false);
        current.value = textOf(control);
        textInput(control, "insertCompositionText", taken === "" ? null : taken, true, time);
      }
    }
    if (textOf(control) !== current.committed) writeValue(control, textOf(control));
    writeSelection(control, selectionFor(control));
    // As in Chromium, one that was given up is a step as well.
    if (textOf(control) === current.value) rememberComposition(control, current.before);
  }
  if (control.isConnected) fireComposition(control, "compositionend", current.text, time);
}

export function isComposing(document: Document): boolean {
  return compositions.has(document) || hostComposing(document);
}

function editable(control: TextControl): boolean {
  return control.isConnected && focusedElement(control.ownerDocument) === control && !control.readOnly && !disabledControl(control);
}

function beginComposition(control: TextControl, time: number): Composition {
  const { start, end } = selectionFor(control);
  const value = textOf(control);
  const session = { control, start, end, value, committed: value, text: "", updated: false, preview: false, before: editState(control) };
  compositions.set(control.ownerDocument, session);
  fireComposition(control, "compositionstart", session.value.slice(start, end), time);
  return session;
}

function textBeforeInput(control: TextControl, type: string, data: string | null, composing: boolean, time: number): boolean {
  return dispatchTrustedEvent(control, new InputEvent("beforeinput", {
    inputType: type, data, isComposing: composing, bubbles: true, composed: true, cancelable: !composing,
  }), time);
}

function textInput(control: TextControl, type: string, data: string | null, composing: boolean, time?: number): void {
  dispatchTrustedEvent(control, new InputEvent("input", {
    inputType: type, data, isComposing: composing, bubbles: true, composed: true,
  }), time);
}

function replaceText(control: TextControl, from: number, to: number, replacement: string, preview = false): boolean {
  const value = textOf(control);
  return control[userValue](value.slice(0, from) + replacement + value.slice(to), preview);
}

function updateComposition(session: Composition, text: string, selection: readonly [number, number] | null, time: number): void {
  const { control, start, end } = session;
  const document = control.ownerDocument;
  if (compositions.get(document) !== session || !editable(control)) return;
  if (textOf(control) !== session.value) {
    // A controlled component can replace the value during input. Its new
    // text takes ownership of the range, so there is no stale span to edit.
    finishComposition(document, time);
    return;
  }
  if (session.updated) setTextSelection(control, start, end, undefined, false, true);
  fireComposition(control, "compositionupdate", text, time);
  if (compositions.get(document) !== session || !editable(control)) return;
  textBeforeInput(control, "insertCompositionText", text, true, time);
  if (compositions.get(document) !== session || !editable(control)) return;
  if (textOf(control) !== session.value) {
    finishComposition(document, time);
    return;
  }
  if (!uncommitted.has(control)) uncommitted.set(control, control.value);
  replaceText(control, start, end, text, true);
  const length = Math.max(0, textOf(control).length - (session.value.length - (end - start)));
  const [anchor, caret] = selection ?? [length, length];
  setTextSelection(control, start + Math.min(anchor, caret, length),
    start + Math.min(Math.max(anchor, caret), length), anchor > caret ? "backward" : "forward", false, true);
  if (!session.updated) writeSelection(control, { start, end, direction: "forward" });
  writePreedit(control, textOf(control).slice(start, start + length), Math.min(caret, length));
  session.preview = length !== 0;
  session.end = start + length;
  session.value = textOf(control);
  session.text = text;
  session.updated = true;
  textInput(control, "insertCompositionText", text === "" ? null : text, true, time);
}

export type ImeKind = "start" | "update" | "commit" | "end";

export function inputComposition(document: Document, target: number, kind: ImeKind,
  text: string, selection: readonly [number, number] | null, time: number): boolean {
  const control = focusedElement(document);
  if (target !== 0 && (control === null || nodeId(control) !== target)) return false;
  if (control !== null && editingHostFor(control) === control && !textControl(control)) return composeInHost(control, kind, text, selection, time);
  let session = compositions.get(document);
  if (session !== undefined && session.control !== control) return false;
  if (!textControl(control) || !editable(control)) {
    finishComposition(document, time);
    return false;
  }
  if (kind === "end") {
    if (session?.updated && session.text !== "") updateComposition(session, "", null, time);
    finishComposition(document, time);
    return false;
  }
  if (kind === "start") {
    if (session === undefined) beginComposition(control, time);
    return false;
  }
  if (kind === "update") {
    if (text === "" && session === undefined) return false;
    session ??= beginComposition(control, time);
    updateComposition(session, text, selection, time);
    // An empty composition is over, though its input method may begin another.
    if (text === "") finishComposition(document, time);
    return false;
  }
  if (session !== undefined) {
    if (numberField(control)) text = numericText(session.value, session.start, session.end, text);
    updateComposition(session, text, null, time);
    finishComposition(document, time);
    return false;
  }
  // An IME can commit without establishing preedit, for example when a
  // single candidate was accepted immediately.
  if (text === "") return false;
  return editText(control, selectionFor(control), text, "insertText", time);
}

type EditState = { value: string; selection: ControlSelection };
type HistoryEntry = { before: EditState; after: EditState; type: string; joined: boolean };
type EditHistory = { undo: HistoryEntry[]; redo: HistoryEntry[]; grouping: boolean };
const editingHistory = new WeakMap<TextControl, EditHistory>();
/** The edits that go on with the step before them. */
const typingTypes = new Set(["insertText", "insertLineBreak", "deleteContentBackward", "deleteContentForward"]);

function editState(control: TextControl): EditState {
  return { value: textOf(control), selection: selectionFor(control) };
}

function endHistoryGroup(control: TextControl): void {
  const history = editingHistory.get(control);
  if (history !== undefined) history.grouping = false;
}

function rememberEdit(control: TextControl, before: EditState, type: string): void {
  let history = editingHistory.get(control);
  if (history === undefined) {
    history = { undo: [], redo: [], grouping: false };
    editingHistory.set(control, history);
  }
  const after = editState(control);
  const prior = history.undo.at(-1);
  // As in Chromium, Backspace after something else is a step of its own, which typing then joins.
  const joins = type === "deleteContentBackward" ? prior?.type === type : typingTypes.has(type);
  if (history.grouping && joins && prior?.after.value === before.value &&
      before.selection.start === before.selection.end && prior.after.selection.end === before.selection.end) {
    // Deleting ends the step where it joins two lines or leaves one empty,
    // but not where it only takes back the Enter that began the step.
    const from = after.selection.start;
    const deletes = type === "deleteContentForward" || type === "deleteContentBackward";
    const joinsLines = deletes && before.value[type === "deleteContentForward" ? before.selection.start : before.selection.start - 1] === "\n";
    const empty = deletes && lineStart(after.value, from) === lineEnd(after.value, from);
    const undoesEnter = joinsLines && !prior.joined && prior.type === "insertLineBreak";
    Object.assign(prior, { after, type, joined: true });
    history.grouping = !(joinsLines || empty) || undoesEnter;
  } else {
    history.undo.push({ before, after, type, joined: false });
    if (history.undo.length > 100) history.undo.shift();
    history.grouping = typingTypes.has(type) || /^delete(Word|SoftLine)/.test(type);
  }
  history.redo.length = 0;
}

/** A composition is a step of its own, or goes on from what was typed right before it. */
function rememberComposition(control: TextControl, before: EditState): void {
  const history = editingHistory.get(control);
  const prior = history?.undo.at(-1);
  if (history?.grouping && prior?.after.value === before.value &&
      prior.after.selection.end === before.selection.end && before.selection.start === before.selection.end) {
    prior.after = editState(control);
    history.redo.length = 0;
  } else rememberEdit(control, before, "insertCompositionText");
  endHistoryGroup(control);
}

function applyEditHistory(control: TextControl, redo: boolean, time: number): boolean {
  if (!editable(control)) return false;
  const history = editingHistory.get(control);
  if (history === undefined) return false;
  const from = redo ? history.redo : history.undo;
  const to = redo ? history.undo : history.redo;
  const entry = from.at(-1);
  if (entry === undefined) return false;
  const type = redo ? "historyRedo" : "historyUndo";
  const value = textOf(control);
  if (!textBeforeInput(control, type, null, false, time)) return true;
  if (!editable(control) || textOf(control) !== value) return false;
  const state = redo ? entry.after : entry.before;
  from.pop();
  to.push(entry);
  history.grouping = false;
  const { start, end, direction } = state.selection;
  editValue(control, selectionFor(control), () => {
    control[userValue](state.value);
    setTextSelection(control, start, end, direction, false);
    return true;
  });
  // The caret of Chromium has moved even if it is back where it was.
  if (state.value.slice(0, end) !== value.slice(0, end)) scheduleControl(control);
  textInput(control, type, null, false, time);
  return false;
}

/**
 * Pasted text as a field takes it: a textarea ends its lines with a line
 * feed, and an input turns them into spaces, dropping those at the end.
 */
function pastedText(control: TextControl, text: string): string {
  return implementsNode(control, HTMLTextAreaElement) ? text.replace(/\r\n?/g, "\n") :
    text.replace(/[\r\n]+$/, "").replace(/\r\n?|\n/g, " ");
}

function numberField(control: TextControl): boolean {
  return implementsNode(control, HTMLInputElement) && control.type === "number";
}

/** The part of an insertion that a number field takes: what can still become a number. */
function numericText(text: string, start: number, end: number, inserted: string): string {
  let taken = "";
  for (const char of inserted) {
    if (/^[-+]?\d*\.?\d*(?:(?<=\d\.?)e[-+]?\d*)?$/i.test(text.slice(0, start) + taken + char + text.slice(end))) taken += char;
  }
  return taken;
}

/** The value a field had before the user edited it, until a change event reports the edits. */
const uncommitted = new WeakMap<TextControl, string>();

function commitChange(control: TextControl, time?: number): void {
  const before = uncommitted.get(control);
  uncommitted.delete(control);
  if (before === undefined) return;
  formHooks.touched(control, true);
  if (before === control.value) return;
  dispatchTrustedEvent(control, new Event("change", { bubbles: true }), time);
}

/** Edits the value and then the selection, which reports only whether it is another one in the end. */
function editValue(control: TextControl, before: ControlSelection, edit: () => boolean): boolean {
  if (!uncommitted.has(control)) uncommitted.set(control, control.value);
  const changed = holdSelectionChange(control, edit);
  if (changed) formHooks.changed(control, true);
  const { start, end } = selectionFor(control);
  if (start !== before.start || end !== before.end) scheduleControl(control);
  return changed;
}

/** The clusters of a text that fit in a number of UTF-16 units. */
function fitting(text: string, room: number): string {
  let end = 0;
  for (let next = clusterEnd(text, 0); end < text.length && next <= room; next = clusterEnd(text, end)) end = next;
  return text.slice(0, end);
}

function editText(control: TextControl, range: { start: number; end: number }, data: string | null, inputType: string, time: number, scripted = false): boolean {
  const before = editState(control);
  const value = before.value;
  const { start, end } = range;
  const length = control.getAttribute("maxlength")?.trim().match(/^\d+/)?.[0];
  // beforeinput reports a paste as the clipboard has it, input as it entered.
  let inserted = data !== null && inputType.startsWith("insertFrom") ? pastedText(control, data) : data;
  const inputData = inputType === "insertText" || inputType.startsWith("insertFrom") ? data : null;
  if (!scripted && !textBeforeInput(control, inputType, inputData, false, time)) return true;
  if (!editable(control) || textOf(control) !== value || start === end && inserted === null) return false;
  // What does not fit or is not part of a number stays out, and so does the edit if nothing is left.
  if (inserted !== null && inserted !== "") {
    if (length !== undefined) inserted = fitting(inserted, Number(length) - value.length + (end - start));
    if (numberField(control)) inserted = numericText(value, start, end, inserted);
    if (inserted === "") return false;
  }
  const replacement = inserted ?? "";
  if (editValue(control, before.selection, () => {
    // Typing what is selected changes nothing, but it is an edit. A field that refuses the text has none.
    if (!replaceText(control, start, end, replacement) &&
        (replacement === "" || value.slice(start, end) !== replacement)) return false;
    const caret = Math.min(start + replacement.length, textOf(control).length);
    setTextSelection(control, caret, caret, undefined, false);
    return true;
  })) {
    rememberEdit(control, before, inputType);
    textInput(control, inputType, inputData === null ? null : inserted, false, time);
  }
  return false;
}

function htmlNumber(value: string | null): number | undefined {
  if (value === null || !/^-?(?:\d+(?:\.\d+)?|\.\d+)(?:[eE][+-]?\d+)?$/.test(value)) return undefined;
  const number = Number(value);
  return Number.isFinite(number) ? number : undefined;
}

function numericAttribute(input: HTMLInputElement, name: string): number | undefined {
  return htmlNumber(input.getAttribute(name));
}

/** Align to the input's step grid. Off-grid values step to the next legal stop. */
export function alignedInputNumber(input: HTMLInputElement, value: number, direction: -1 | 0 | 1): number {
  const range = input.type === "range";
  const min = numericAttribute(input, "min") ?? (range ? 0 : -Infinity);
  const max = Math.max(min, numericAttribute(input, "max") ?? (range ? 100 : Infinity));
  const clamp = (n: number) => Math.max(min, Math.min(max, n));
  const any = input.getAttribute("step")?.toLowerCase() === "any";
  if (any) return direction === 0 ? clamp(value) : clamp(value + direction * (range ? max / 100 - min / 100 : 1));
  const attr = numericAttribute(input, "step");
  const step = attr !== undefined && attr > 0 ? attr : 1;
  const base = numericAttribute(input, "min") ?? numericAttribute(input, "value") ?? 0;
  // Decimal steps such as 0.1 must land on the same grid across repeated actions.
  const index = (n: number) => Number(((n - base) / step).toPrecision(15));
  const at = index(value);
  const next = direction > 0 ? Math.floor(at) + 1 : direction < 0 ? Math.ceil(at) - 1 : Math.round(at);
  const bounded = Math.max(Math.ceil(index(min)), Math.min(Math.floor(index(max)), next));
  return clamp(Number((base + bounded * step).toPrecision(15)));
}

export function stepAccessibleValue(input: HTMLInputElement, direction: -1 | 1, time: number): void {
  const next = alignedInputNumber(input, Number(input.value), direction);
  if (Number.isFinite(next)) setAccessibleValue(input, String(next), time);
}

/** An arrow key steps a number field, and reports it as text the user entered. */
function stepNumber(input: HTMLInputElement, direction: -1 | 1, time: number): void {
  const { value } = input;
  // An empty field counts from zero.
  const next = String(alignedInputNumber(input, Number(value), direction));
  if (!textBeforeInput(input, "insertText", next, false, time) || !editable(input) || input.value !== value || next === value) return;
  if (!editValue(input, selectionFor(input), () => input[userValue](next))) return;
  editingHistory.delete(input);
  scheduleControl(input);
  dispatchTrustedEvent(input, new Event("input", { bubbles: true, composed: true }), time);
  commitChange(input, time);
}

/** Native setters bypass an application-installed value setter, as user input does. */
export function setAccessibleValue(target: Element, value: string | number, time: number, events = true): void {
  if (target.getAttribute("aria-readonly") === "true") return;
  if (implementsNode(target, HTMLElement) && isEditingHost(target) && typeof value === "string") {
    target.innerText = value;
    return;
  }
  const numeric = implementsNode(target, HTMLInputElement) && (target.type === "range" || target.type === "number");
  const picked = implementsNode(target, HTMLInputElement) && (isDateType(target.type) || target.type === "color");
  if (!textControl(target) && !numeric && !picked || typeof value === "number" && (!numeric || !Number.isFinite(value))) return;
  if (typeof value === "number" && implementsNode(target, HTMLInputElement)) value = alignedInputNumber(target, value, 0);
  if (target.readOnly || disabledControl(target) || !target[userValue](String(value))) return;
  editingHistory.delete(target);
  if (!events) return;
  dispatchTrustedEvent(target, new Event("input", { bubbles: true, composed: true }), time);
  dispatchTrustedEvent(target, new Event("change", { bubbles: true }), time);
}

export function setAccessibleSelection(target: Element, offsets: unknown, time: number): boolean {
  if (!textControl(target) || !Array.isArray(offsets) || offsets.length !== 2) return false;
  const [anchor, extent] = offsets;
  const valid = (offset: unknown): offset is number =>
    typeof offset === "number" && Number.isInteger(offset) && offset >= 0 && offset <= textOf(target).length;
  if (!valid(anchor) || !valid(extent)) return false;
  const document = target.ownerDocument;
  // Chromium exposes the new selection to synchronous focus listeners.
  setTextSelection(target, Math.min(anchor, extent), Math.max(anchor, extent), anchor > extent ? "backward" : "forward");
  focus(document, target, false, time);
  return target.isConnected && focusedElement(document, false) === target;
}

export function replaceAccessibleText(target: Element, value: string, time: number): void {
  if (!textControl(target) || target.readOnly || disabledControl(target) || target.getAttribute("aria-readonly") === "true") return;
  const document = target.ownerDocument;
  focus(document, target, false, time);
  if (target.ownerDocument === document && editable(target)) editText(target, selectionFor(target), value, "insertText", time);
}

/** Whether copy and cut at `target` act on its own text rather than the document selection. */
export function clipboardControl(document: Document, target: Element): boolean {
  return target === focusedElement(document) && textControl(target);
}

export function clipboardSelection(document: Document, target: Element): string {
  if (!clipboardControl(document, target) || !textControl(target) ||
      implementsNode(target, HTMLInputElement) && target.type === "password") return "";
  const { start, end } = selectionFor(target);
  return textOf(target).slice(start, end);
}

/** Whether an execCommand name is Select All, in a document that has a window. */
function selectAllCommand(document: Document, commandId: string): boolean {
  return lowerAscii(String(commandId)) === "selectall" && documents.get(document)!.view !== null;
}

/** The platform's copy or cut for an execCommand name, when the document has a clipboard. */
function clipboardCommand(document: Document, commandId: string): ((target: Element, time: number) => void) | null {
  const command = lowerAscii(String(commandId));
  const clipboard = documents.find(document)?.platform?.clipboard;
  if (clipboard === undefined || command !== "copy" && command !== "cut") return null;
  return (target, time) => clipboard(target, command === "copy" ? "c" : "x", time);
}

export function editClipboardSelection(document: Document, target: Element, type: "deleteByCut" | "insertFromPaste",
                                       text: string | null, time: number): void {
  if (target !== focusedElement(document) || !target.isConnected || !textControl(target) || !editable(target)) return;
  const range = selectionFor(target);
  if (type === "deleteByCut" && range.start === range.end) return;
  editText(target, range, text, type, time);
}

/** The default action of dropping text on a field: it goes where it was dropped, selected. */
export function dropIntoField(document: Document, target: Element, text: string, x: number, y: number, time: number): boolean {
  focusFromPointer(document, target, time, true, { x, y });
  const control = focusedElement(document);
  const hit = textControl(control) && control.contains(target) && editable(control) ? pointerTextOffset(control, x, y) : null;
  if (hit === null) return false;
  const field = control as TextControl;
  const before = textOf(field);
  const start = Math.min(hit.offset, before.length);
  editText(field, { start, end: start }, text, "insertFromDrop", time);
  const added = textOf(field).length - before.length;
  if (added <= 0) return false;
  setTextSelection(field, start, start + added, undefined, false);
  return true;
}

function editControl(control: TextControl, key: string, time: number, text: string | null, scripted = false): boolean {
  const value = textOf(control);
  const { start, end } = selectionFor(control);
  let from = Math.min(start, value.length);
  let to = Math.min(end, value.length);
  let data: string | null;
  let inputType: string;
  switch (key) {
    case "Backspace":
      if (from === to) from = backspaceStart(value, from);
      data = null;
      inputType = "deleteContentBackward";
      break;
    case "Delete":
      if (from === to) to = clusterEnd(value, to);
      data = null;
      inputType = "deleteContentForward";
      break;
    case "Enter":
      if (!implementsNode(control, HTMLTextAreaElement)) return false;
      data = "\n";
      inputType = "insertLineBreak";
      break;
    default:
      if (text === null) return false;
      data = text;
      inputType = "insertText";
  }
  return editText(control, { start: from, end: to }, data, inputType, time, scripted);
}

/** Delete to a word's or line's edge, or the selection. */
function deleteInControl(control: TextControl, command: EditingCommand, time: number): boolean {
  const { start, end } = selectionFor(control);
  const forward = command.endsWith("Forward");
  if (start !== end) return editText(control, { start, end }, null, `deleteContent${forward ? "Forward" : "Backward"}`, time);
  const caret = { upstream: caretStates.get(control)?.upstream ?? false, x: null };
  const to = command.startsWith("deleteWord") ? wordFrom(control, start, forward) :
    moveByLine(control, start, "lineboundary", forward, caret).offset;
  return editText(control, { start: Math.min(start, to), end: Math.max(start, to) }, null, command, time);
}

const arrowKeys = new Set(["ArrowLeft", "ArrowRight", "ArrowUp", "ArrowDown"]);
const movementKeys = new Set(["ArrowLeft", "ArrowRight", "ArrowUp", "ArrowDown", "Home", "End", "PageUp", "PageDown"]);

/** Whether a field shows its value as bullets, which have no words. */
function concealed(control: TextControl): boolean {
  return implementsNode(control, HTMLInputElement) && control.type === "password";
}

function wordFrom(control: TextControl, offset: number, forward: boolean): number {
  if (concealed(control)) return forward ? textOf(control).length : 0;
  return moveWord(textOf(control), offset, forward, !!documents.get(control.ownerDocument)!.platform?.windows);
}

/** Move a field's caret over the lines on screen, or over those of the value in a document without layout. */
function moveByLine(control: TextControl, offset: number, granularity: "line" | "lineboundary", forward: boolean,
                    { upstream, x }: { upstream: boolean; x: number | null }): { offset: number; upstream: boolean; x: number | null } {
  try {
    const id = nodeId(control);
    const moved = nativeRead(control, 19, {
      anchor: id, anchorOffset: offset, anchorUpstream: upstream, offset, upstream, scope: 0, alter: "move",
      direction: forward ? "forward" : "backward", granularity, xHint: x,
    }) as { offset: number; upstream: boolean; xHint: number | null } | null;
    if (moved !== null) return { offset: moved.offset, upstream: moved.upstream, x: moved.xHint };
  } catch {
    // Without layout only the value's own breaks make lines.
  }
  const { value } = control;
  const start = lineStart(value, offset);
  const end = lineEnd(value, offset);
  let to: number;
  if (granularity === "lineboundary") to = forward ? end : start;
  else if (forward) to = end < value.length ? Math.min(end + 1 + offset - start, lineEnd(value, end + 1)) : value.length;
  else to = start > 0 ? Math.min(lineStart(value, start - 1) + offset - start, start - 1) : 0;
  return { offset: to, upstream: false, x: null };
}

/** The lines that a page key passes: those that fit in the part of the field it moves. */
function pageLines(control: TextControl): number {
  const height = parseFloat(computed(control, "line-height")) || parseFloat(computed(control, "font-size")) * 1.2;
  const { clientHeight } = control as TextControl & { clientHeight: number };
  return Math.max(1, Math.floor(clientHeight * 0.875 / height)) || 1;
}

function moveTextCaret(control: TextControl, event: KeyboardEvent, word: boolean): void {
  const value = textOf(control);
  const { start, end, direction } = selectionFor(control);
  const backward = direction === "backward";
  const focus = backward ? start : end;
  const anchor = backward ? end : start;
  const multiline = implementsNode(control, HTMLTextAreaElement);
  const root = event.ctrlKey || event.metaKey;
  const forward = ["ArrowRight", "ArrowDown", "End", "PageDown"].includes(event.key);
  const old = caretStates.get(control);
  // Where a line wraps, a selection starts on the line after and ends on the one
  // before. As in Chromium, Shift with up or down has it the other way around.
  const upstream = (offset: number, swapped = false) => start === end ? old?.upstream ?? false :
    lineStart(value, offset) !== offset && (offset === end) !== swapped;
  let to: { offset: number; upstream: boolean; x: number | null } = { offset: focus, upstream: false, x: null };
  if (event.key === "ArrowLeft" || event.key === "ArrowRight") {
    if (word) to.offset = wordFrom(control, focus, forward);
    else if (!event.shiftKey && start !== end) to.offset = forward ? end : start;
    else to.offset = forward ? clusterEnd(value, focus) : clusterStart(value, focus);
  } else if (!multiline) {
    if (event.key.startsWith("Page")) return;
    to.offset = forward ? value.length : 0;
  } else if (event.key === "Home" || event.key === "End") {
    const at = { upstream: upstream(focus), x: null };
    if (root) to.offset = forward ? value.length : 0;
    else to = moveByLine(control, focus, "lineboundary", forward, at);
  } else {
    const page = event.key.startsWith("Page");
    if (root && page) return;
    // Without Shift, macOS moves from the end of a selection that the key points to.
    const from = event.shiftKey || !documents.get(control.ownerDocument)!.platform?.mac ? focus : forward ? end : start;
    to = { upstream: upstream(from, event.shiftKey), x: old?.x ?? null, offset: from };
    if (to.upstream && start !== end) to.x ??= moveByLine(control, from, "line", forward, { upstream: false, x: null }).x;
    const paragraph = lineStart(value, to.offset);
    for (let line = page ? pageLines(control) : 1; line > 0;) {
      const next = moveByLine(control, to.offset, "line", forward, to);
      // With Control the arrows go to the next paragraph. As in Chromium they stop
      // where the next line has the caret at the offset at which this one ends.
      if (root && next.offset === to.offset) break;
      to = next;
      if (!root || lineStart(value, to.offset) !== paragraph || to.offset === (forward ? value.length : 0)) line--;
    }
    // A page that ends on the last line goes to its end, and to the start on the first.
    const edge = forward ? value.length : 0;
    if (page && moveByLine(control, to.offset, "lineboundary", forward, to).offset === edge) to.offset = edge;
  }
  const from = event.shiftKey ? anchor : to.offset;
  const wraps = to.upstream && !event.shiftKey;
  // A key that moves nothing leaves the place that the next line keeps.
  const stays = from === anchor && to.offset === focus && wraps === (old?.upstream ?? false);
  if (event.key === "Home" || event.key === "End") endHistoryGroup(control);
  moveSelection(control, from, to.offset, { upstream: wraps, x: to.x ?? (stays ? old?.x ?? null : null), press: null });
}

/** macOS's Control+A and Control+E in a field, as moveToParagraphEdge in a host. */
function moveToLineEdge(control: TextControl, forward: boolean, extend: boolean): void {
  const value = textOf(control);
  const { start, end, direction } = selectionFor(control);
  const to = forward ? lineEnd(value, end) : lineStart(value, start);
  if (!extend) moveSelection(control, to, to);
  else if (start === end) moveSelection(control, start, to);
  else if (direction === "backward") moveSelection(control, forward ? to : end, forward ? start : to);
  else moveSelection(control, forward ? start : to, forward ? to : end);
}

export function spaceActivates(target: Element | null): target is HTMLElement {
  return implementsNode(target, HTMLButtonElement) || implementsNode(target, HTMLInputElement) &&
    ["button", "submit", "reset", "radio", "checkbox", "color", "file"].includes(target.type);
}

export function editFocusedDocument(root: Document, command: string, time: number): void {
  const document = focusedFrameDocument(root);
  (documents.get(document)!.frames?.menuEdit ?? menuEdit)(document, command, time);
}

/** Run a desktop menu's editing default on the current focus. */
export function menuEdit(document: Document, command: string, time: number, target = focusedElement(document)): boolean {
  if (command === "selectAll" && (target === null || !textControl(target))) {
    if (target !== focusedElement(document)) return false;
    if (target !== null && implementsNode(target, HTMLSelectElement) && isListBox(target)) selectAllIn(target, time);
    else selectAllContents(document, target, time);
    return false;
  }
  if (target === null) return false;
  if (command === "cut" || command === "copy" || command === "paste" || command === "pastePlainText") {
    const action = { cut: "x", copy: "c", paste: "v", pastePlainText: "plain" }[command];
    documents.get(document)!.platform?.clipboard?.(target, action, time);
    return false;
  }
  if ((command === "undo" || command === "redo") && target === focusedElement(document) && editingHostFor(target) === target) {
    return replayHistory(target, command === "redo", time);
  }
  if (target !== focusedElement(document) || !target.isConnected || disabledControl(target) || !textControl(target)) return false;
  if (command === "selectAll" &&
      dispatchTrustedEvent(target, new Event("selectstart", { bubbles: true, cancelable: true, composed: true }), time)) {
    moveSelection(target, 0, textOf(target).length);
  }
  if (command === "undo" || command === "redo") return applyEditHistory(target, command === "redo", time);
  return false;
}

export function keyboardDefault(document: Document, target: Element, key: KeyboardEvent, time: number, text: string | null): boolean {
  if (key.type === "keydown" && key.key === "Escape" && !key.ctrlKey && !key.altKey && !key.metaKey) {
    if (!key.isComposing) popoverHooks.closeRequest(document);
    if (isComposing(document)) inputComposition(document, 0, "end", "", null, time);
    else if (!key.isComposing && implementsNode(target, HTMLInputElement) && target.type === "search" && editable(target) &&
        textOf(target) !== "" && target[userValue]("")) {
      dispatchTrustedEvent(target, new Event("input", { bubbles: true, composed: true }), time);
      dispatchTrustedEvent(target, new Event("search", { bubbles: true }), time);
    }
    return false;
  }
  if (!key.isComposing && key.type === "keydown" && key.key.toLowerCase() === "v" && key.shiftKey &&
      (documents.get(document)!.platform?.mac ? key.metaKey && key.altKey && !key.ctrlKey : key.ctrlKey && !key.altKey && !key.metaKey)) {
    return menuEdit(document, "pastePlainText", time, target);
  }
  if (!key.isComposing && key.type === "keydown" && (key.ctrlKey || key.metaKey) && !key.altKey && !key.shiftKey) {
    const letter = key.key.toLowerCase();
    if (letter === "c" || letter === "x" || letter === "v") {
      return menuEdit(document, letter === "c" ? "copy" : letter === "x" ? "cut" : "paste", time, target);
    }
  }
  const clipboardKey = key.isComposing || key.type !== "keydown" || key.altKey || key.metaKey || documents.get(document)!.platform?.mac ? null :
    key.key === "Insert" && key.ctrlKey && !key.shiftKey ? "copy" : key.key === "Insert" && key.shiftKey && !key.ctrlKey ? "paste" :
    key.key === "Delete" && key.shiftKey && !key.ctrlKey ? "cut" : null;
  if (clipboardKey !== null) return menuEdit(document, clipboardKey, time, target);
  if (!key.isComposing && key.type === "keydown" && key.key.toLowerCase() === "a" &&
      (documents.get(document)!.platform?.mac ? key.metaKey && !key.ctrlKey : key.ctrlKey || key.metaKey) &&
      !key.altKey && !key.shiftKey) {
    return menuEdit(document, "selectAll", time, target);
  }
  if (!key.isComposing && target === focusedElement(document) && implementsNode(target, HTMLInputElement) && !disabledControl(target)) {
    const handled = controlOf(target)?.key?.(target, key, time, text);
    if (handled !== undefined) return handled;
  }
  if (!key.isComposing && target === focusedElement(document) && implementsNode(target, HTMLSelectElement) && target.isConnected && !disabledControl(target) &&
      selectKey(target, key, time, text, documents.get(document)!.platform?.mac === true)) return true;
  const word = (key.key === "ArrowLeft" || key.key === "ArrowRight") && !key.metaKey &&
    (documents.get(document)!.platform?.mac ? key.altKey && !key.ctrlKey : key.ctrlKey && !key.altKey);
  if (!key.isComposing && key.type === "keydown" && (!key.altKey || word) && target === focusedElement(document) &&
      target.isConnected && !disabledControl(target) && textControl(target)) {
    const letter = key.key.toLowerCase();
    if ((key.ctrlKey || key.metaKey) && (letter === "z" || letter === "y" && !key.shiftKey)) {
      return menuEdit(document, key.shiftKey || letter === "y" ? "redo" : "undo", time, target);
    }
    if (documents.get(document)!.platform?.mac && key.ctrlKey && !key.metaKey && (letter === "a" || letter === "e")) {
      moveToLineEdge(target, letter === "e", key.shiftKey);
      return false;
    }
    if (implementsNode(target, HTMLInputElement) && target.type === "number" && (key.key === "ArrowUp" || key.key === "ArrowDown")) {
      if (editable(target)) stepNumber(target, key.key === "ArrowUp" ? 1 : -1, time);
      return true;
    }
    if ((key.key === "ArrowUp" || key.key === "ArrowDown") && !key.shiftKey && !key.ctrlKey && !key.metaKey && implementsNode(target, HTMLInputElement) &&
        openSuggestions(target, time, key.key)) return true;
    if (movementKeys.has(key.key)) {
      moveTextCaret(target, key, word);
      return false;
    }
  }
  const modifiers = key.ctrlKey || key.altKey || key.metaKey;
  const platform = documents.get(document)!.platform;
  const command = modifiers ? editingKeybinding(platform?.mac ? "macos" : platform?.windows ? "windows" : "linux", key) : null;
  if (command !== null && target === focusedElement(document) && textControl(target) && editable(target)) {
    return deleteInControl(target, command, time);
  }
  if (key.isComposing || modifiers && text === null) return false;
  if (!modifiers && key.type === "keydown" && key.key === "Tab") {
    moveTabFocus(document, key.shiftKey, time);
    return false;
  }
  if (target !== focusedElement(document) || !target.isConnected || disabledControl(target)) return false;
  if (!modifiers && key.type === "keydown" && key.key === "Enter" && implementsNode(target, HTMLInputElement) &&
      (editableInputTypes.has(target.type) || isDateType(target.type))) {
    if (textControl(target) && editable(target) && !textBeforeInput(target, "insertLineBreak", null, false, time)) return true;
    if (textControl(target)) commitChange(target, time);
    implicitSubmit(target, time);
  } else if (!modifiers && key.type === "keydown" && arrowKeys.has(key.key) && implementsNode(target, HTMLInputElement) && target.type === "radio") {
    const forward = key.key === "ArrowRight" || key.key === "ArrowDown";
    const others = new Set<Node>(target.radioGroup());
    const group = [...knownDescendants(target.getRootNode())].filter((node): node is HTMLInputElement =>
      node === target || others.has(node) && focusable(node as HTMLInputElement));
    const next = group.at((group.indexOf(target) + (forward ? 1 : -1)) % group.length)!;
    if (next === target) return false;
    focus(document, next, false, time);
    if (focusedElement(document) === next) keyClick(next, time);
    return true;
  } else if (key.type === "keydown" && key.key === "Enter" && !modifiers && isLink(target) && implementsNode(target, HTMLElement) ||
      !modifiers && detailsForSummary(target) !== null && implementsNode(target, HTMLElement) &&
      (key.type === "keydown" && key.key === "Enter" || key.type === "keyup" && key.key === " ")) {
    keyClick(target, time);
  } else if (!modifiers && spaceActivates(target) &&
      (key.type === "keydown" && key.key === "Enter" && !(implementsNode(target, HTMLInputElement) && ["radio", "checkbox"].includes(target.type)) ||
       key.type === "keyup" && key.key === " ")) {
    keyClick(target, time);
  } else if (key.type === "keydown" && textControl(target) && !target.readOnly) {
    return editControl(target, key.key, time, text);
  }
  return false;
}

export class HTMLStyleElement extends HTMLElement {
  declare media: string;
  declare type: string;

  get sheet(): CSSStyleSheet | null { return attachedSheet(this); }
  get disabled(): boolean { return this.sheet?.disabled ?? false; }
  set disabled(value: boolean) { if (this.sheet !== null) this.sheet.disabled = value; }

  override [attributeChanged](name: string): void {
    super[attributeChanged](name);
    if (name === "type" && !isCSS(this)) removeSheet(this);
    else if (name === "type" && this.isConnected) syncStyleText(this);
  }
}
reflect(HTMLStyleElement.prototype, { media: "media", type: "type" });

export class HTMLLinkElement extends HTMLElement {
  declare rel: string;
  declare media: string;

  get href(): string { return resolvedURL(this, "href"); }
  set href(value: string) { this.setAttribute("href", value); }
  get sheet(): CSSStyleSheet | null { return attachedSheet(this); }

  override [attributeChanged](name: string): void {
    super[attributeChanged](name);
    if (name === "rel" || name === "href") {
      removeSheet(this);
      syncLinkSheet(this);
    }
  }
}
reflect(HTMLLinkElement.prototype, { media: "media", rel: "rel" });
reflect(HTMLLinkElement.prototype, { disabled: "disabled" }, true);

type SheetOwner = HTMLStyleElement | HTMLLinkElement;
type SheetHost = {
  query(kind: number, id: number): unknown;
  cssParseRule(rule: string): string | null;
  cssSpecifiedValue?(name: string, value: string): string | null;
  /** The rules of a sheet that others import, and null if it did not load. */
  cssImportedRules?(url: string): readonly string[] | null;
  /** What the sheet of an element imports that could not be read, with or without what its imports import. */
  cssMissingImports?(id: number, nested: boolean): readonly string[];
  /** Gives the engine the text of a sheet that others import. */
  cssAddImport?(url: string, css: string): void;
};
type SheetBacking = {
  count: number;
  text?: string;
  href?: string;
  packedLink?: string;
  raw: boolean;
  rules?: readonly string[];
  sheet?: CSSStyleSheet;
  /** Bumped for each load of the stylesheet, so stale load events are dropped. */
  loads?: number;
};
const sheetBackings = shared("document.sheetBackings", () => new WeakMap<SheetOwner, SheetBacking>());

function styleText(owner: HTMLStyleElement): string {
  return [...owner.childNodes].filter(child => implementsNode(child, Text)).map(child => child.data).join("");
}

function isCSS(owner: HTMLStyleElement): boolean {
  return owner.type === "" || lowerAscii(owner.type) === "text/css";
}

function isSheetOwner(node: Node): node is SheetOwner {
  return implementsNode(node, HTMLStyleElement) || implementsNode(node, HTMLLinkElement);
}

function backing(owner: SheetOwner): SheetBacking {
  let state = sheetBackings.get(owner);
  if (state === undefined) sheetBackings.set(owner, state = { count: 0, raw: false });
  return state;
}

function insertSheetRule(owner: SheetOwner, state: SheetBacking, index: number, rule: string): void {
  journalFor(owner)?.record(Opcode.SheetInsert, nodeId(owner), index, rule);
  state.count++;
}

function removeSheetRule(owner: SheetOwner, state: SheetBacking, index: number): void {
  journalFor(owner)?.record(Opcode.SheetDelete, nodeId(owner), index, 0);
  state.count--;
}

function replaceSheetRecords(owner: SheetOwner, state: SheetBacking, rules: readonly string[]): void {
  while (state.count !== 0) removeSheetRule(owner, state, state.count - 1);
  for (const [index, rule] of rules.entries()) insertSheetRule(owner, state, index, rule);
}

function normalizeSheet(owner: SheetOwner, state: SheetBacking): readonly string[] {
  if (!state.raw) return state.rules ?? [];
  const document = owner.ownerDocument;
  const host = documents.get(document)!.cssom;
  if (host === undefined) fail("NotSupportedError", "Stylesheet rules require the document engine");
  flushDocument(document);
  const serialized = host.query(10, nodeId(owner)) as string[];
  replaceSheetRecords(owner, state, serialized);
  state.raw = false;
  return state.rules = serialized;
}

function removeSheet(owner: SheetOwner): void {
  const state = sheetBackings.get(owner);
  if (state === undefined) return;
  if (state.sheet !== undefined) detachSheet(state.sheet);
  state.sheet = undefined;
  state.rules = undefined;
  state.text = undefined;
  state.raw = false;
  replaceSheetRecords(owner, state, []);
}

function syncStyleText(owner: HTMLStyleElement, changed = false): void {
  if (!owner.isConnected || !isCSS(owner)) return;
  const state = backing(owner);
  const text = styleText(owner);
  if (!changed && state.text === text) return;
  if (state.sheet !== undefined) detachSheet(state.sheet);
  state.sheet = undefined;
  state.rules = undefined;
  state.text = text;
  state.raw = text !== "";
  replaceSheetRecords(owner, state, text === "" ? [] : [text]);
  queueSheetLoad(owner, state, /@import/i.test(text));
}

/** Fires the `load` event of a sheet's owner once what it imports is there, or `error` if something is not. */
function queueSheetLoad(owner: SheetOwner, state: SheetBacking, imports = true): void {
  const generation = state.loads = (state.loads ?? 0) + 1;
  const current = () => state.loads === generation && owner.isConnected;
  const settle = (loaded: boolean) => {
    if (current()) dispatchTrustedEvent(owner, new Event(loaded ? "load" : "error"));
  };
  queueDocumentTask(owner.ownerDocument, () => {
    if (!current()) return;
    if (imports) void loadImports(owner, current, settle);
    else settle(true);
  });
}

/**
 * Loads what the sheet of an element imports. The engine reads what is in the
 * pack itself, and the server of the document can have the rest.
 */
function loadImports(owner: SheetOwner, current: () => boolean, settle: (loaded: boolean) => void): void | Promise<void> {
  const document = owner.ownerDocument;
  const { bindings: host, frameNetwork, cssom } = documents.get(document)!;
  const missing = (nested: boolean) => {
    flushDocument(document);
    cssom?.query(13, nodeId(owner));
    return cssom?.cssMissingImports?.(nodeId(owner), nested) ?? [];
  };
  // As in Chromium, only what the sheet itself imports counts for the event.
  const done = () => settle(missing(false).length === 0);
  let urls = missing(true);
  if (urls.length === 0 || !host?.servedOrigin || frameNetwork === undefined) return done();
  return (async () => {
    const asked = new Set<string>();
    while (current() && (urls = urls.filter(url => !asked.has(url))).length > 0) {
      await Promise.all(urls.map(async url => {
        asked.add(url);
        const css = await fetchedStyle(frameNetwork, url);
        if (css !== undefined) cssom!.cssAddImport!(url, css);
      }));
      urls = missing(true);
    }
    if (current()) done();
  })();
}

async function fetchedStyle(network: FrameNetwork, url: string): Promise<string | undefined> {
  try {
    const response = await network.fetch(url);
    const type = response.headers.get("content-type") ?? "";
    if (response.ok && /^text\/css(?:;|$)/i.test(type.trim())) return await response.text();
  } catch { /* The error event reports a failed request. */ }
  return undefined;
}

function isStylesheetLink(link: HTMLLinkElement): boolean {
  const rel = lowerAscii(link.rel).split(/[\t\n\f\r ]+/);
  return rel.includes("stylesheet") && !rel.includes("alternate");
}

// A stylesheet link connected after load: the engine reads same-origin hrefs
// from the pack. Like a browser, fire `load` once the sheet applies and `error`
// when it cannot, from a task, so listeners added right after insertion run.
function syncLinkSheet(link: HTMLLinkElement): void {
  if (!link.isConnected || !isStylesheetLink(link)) return;
  const href = link.getAttribute("href");
  if (href === null || href === "") return;
  const state = backing(link);
  if (state.packedLink !== href || state.href === undefined) {
    if (state.sheet !== undefined) detachSheet(state.sheet);
    state.sheet = undefined;
    state.rules = undefined;
    state.href = link.href;
    state.packedLink = href;
    state.raw = true;
  }
  const document = link.ownerDocument;
  const record = documents.get(document)!;
  const host = record.bindings;
  const generation = state.loads = (state.loads ?? 0) + 1;
  const current = () => state.loads === generation && link.isConnected && link.getAttribute("href") === href;
  const applied = () => {
    if (host === undefined) return false;
    flushDocument(document);
    return host.query(13, nodeId(link)) === true;
  };
  const settle = (loaded: boolean) => dispatchTrustedEvent(link, new Event(loaded ? "load" : "error"));
  const finish = () => {
    if (!current()) return;
    if (applied()) return void loadImports(link, current, settle);
    const network = host?.servedOrigin ? record.frameNetwork : undefined;
    if (network === undefined) return settle(false);
    void (async () => {
      const css = await fetchedStyle(network, link.href);
      if (!current()) return;
      if (css !== undefined) replaceSheetRecords(link, state, [css === "" ? " " : css]);
      if (css !== undefined && applied()) await loadImports(link, current, settle);
      else settle(false);
    })();
  };
  if (host !== undefined) host.postTask(finish);
  else Promise.resolve().then(finish);
}

function attachedSheet(owner: SheetOwner): CSSStyleSheet | null {
  if (!owner.isConnected) return null;
  const state = backing(owner);
  if (implementsNode(owner, HTMLStyleElement)) {
    if (!isCSS(owner)) return null;
  } else {
    const rel = lowerAscii(owner.rel).split(/[\t\n\f\r ]+/);
    if (state.href === undefined || owner.getAttribute("href") !== state.packedLink ||
        !rel.includes("stylesheet") || rel.includes("alternate")) return null;
    if (state.sheet === undefined) state.raw = true;
  }
  return state.sheet ??= createSheet(owner, state.href ?? null, {
    read: () => normalizeSheet(owner, state),
    parse: rule => {
      const host = documents.get(owner.ownerDocument)!.cssom;
      if (host === undefined) fail("NotSupportedError", "Stylesheet rules require the document engine");
      return host.cssParseRule(rule);
    },
    insert: (index, rule) => insertSheetRule(owner, state, index, rule),
    remove: index => removeSheetRule(owner, state, index),
    load: () => queueSheetLoad(owner, state),
    base: () => state.href ?? owner.ownerDocument.URL,
    imported: url => {
      const document = owner.ownerDocument;
      const host = documents.get(document)!.cssom;
      flushDocument(document);
      host?.query(13, nodeId(owner));
      return host?.cssImportedRules?.(url) ?? null;
    },
  });
}

export function installCSSOM(document: Document, host: SheetHost, packedLinks: readonly [number, string][] = []): void {
  documents.get(document)!.cssom = host;
  for (const [id, href] of packedLinks) {
    const node = connectedInputTarget(document, id);
    if (!implementsNode(node, HTMLLinkElement)) continue;
    const state = backing(node);
    state.href = href;
    state.packedLink = node.getAttribute("href") ?? "";
    state.raw = true;
  }
}

type FrameWindow = Window & { document: Document };
type FrameNetwork = {
  fetch: import("./fetch.js").Fetch;
  post: (callback: () => void) => void;
  script: (element: HTMLScriptElement) => Promise<void>;
};
export function installFrameNetwork(document: Document, services: FrameNetwork): void {
  const state = documents.get(document)!;
  state.frameNetwork = services;
  for (const owner of state.importers ?? []) queueSheetLoad(owner, backing(owner));
  state.importers = undefined;
}

type FrameContent = {
  window: FrameWindow;
  write?: (parsed: ParsedHtmlDocument, active: () => boolean) => Promise<void>;
};
type FrameList = {
  global: Record<PropertyKey, unknown>;
  attach: (id: number, element: HTMLIFrameElement, base: string, url: string, quirks: QuirksMode, opaque: boolean, reuse: boolean) => FrameContent;
  children: Map<HTMLIFrameElement, Document>;
  setFocus(next: FocusTarget | null, preventScroll: boolean, time?: number, silentBlur?: boolean, silentFocus?: boolean,
    anyElement?: boolean): void;
  tabFocus: typeof tabFocus;
  menuEdit: typeof menuEdit;
  windowState(focused: boolean, visible: boolean, notify: boolean, time?: number): void;
  windowEvent(type: string, time?: number): void;
  loads: Map<HTMLIFrameElement, AbortController>;
  opaque: Set<HTMLIFrameElement>;
  initial: Set<HTMLIFrameElement>;
  detach: (id: number) => void;
  windows: Map<HTMLIFrameElement, FrameWindow>;
  names: Map<HTMLIFrameElement, { value: string }>;
  properties: Map<string, () => FrameWindow>;
  namedWindows: Map<string, FrameWindow>;
};

const windowNameTags = new Set(["embed", "form", "img", "object"]);

/**
 * Every `id` and `name` an element has had. Scripts read globals that don't
 * exist to detect features, and for those a lookup stops here instead of
 * walking the document.
 */
const elementNames = shared("document.elementNames", () => new Set<string>());
/** What nodes without objects had: ids and names of those, and the names of elements. */
const deferredNames = shared("document.deferredNames", () => ({ ids: new Set<string>(), tags: new Set<string>() }));

function windowElements(document: Document): Map<string, Element[]> {
  const state = documents.get(document)!;
  if (state.windowElements) return state.windowElements;
  const elements = new Map<string, Element[]>();
  function add(key: string | null, element: Element): void {
    if (!key) return;
    const matches = elements.get(key);
    if (matches) matches.push(element);
    else elements.set(key, [element]);
  }
  for (const node of descendants(document)) {
    if (!implementsNode(node, Element)) continue;
    const id = node.getAttributeNS(null, "id");
    add(id, node);
    if (node.namespaceURI === HTML_NAMESPACE && windowNameTags.has(node.localName)) {
      const name = node.getAttributeNS(null, "name");
      if (name !== id) add(name, node);
    }
  }
  return state.windowElements = elements;
}

function windowNamedProperties(document: Document): object {
  const target = Object.create(EventTarget.prototype);
  Object.defineProperty(target, Symbol.toStringTag, { value: "WindowProperties", configurable: true });
  const lists = new Map<string, WeakRef<HTMLCollection<Element>>>();
  const lookup = (key: PropertyKey) => {
    if (typeof key !== "string" || !key || Reflect.has(target, key)) return undefined;
    const frame = documents.find(document)?.frames?.namedWindows.get(key);
    if (frame) return frame;
    const matches = elementNames.has(key) ? windowElements(document).get(key) : undefined;
    if (!matches || matches.length === 1) return matches?.[0];
    const cached = lists.get(key)?.deref();
    if (cached) return cached;
    const list = new HTMLCollection(() => windowElements(document).get(key) ?? []);
    lists.set(key, new WeakRef(list));
    return list;
  };
  return new Proxy(target, {
    get(target, key, receiver) {
      return lookup(key) ?? Reflect.get(target, key, receiver);
    },
    has(target, key) { return Reflect.has(target, key) || lookup(key) !== undefined; },
    getOwnPropertyDescriptor(target, key) {
      const value = lookup(key);
      return value === undefined ? Reflect.getOwnPropertyDescriptor(target, key) :
        { value, writable: true, enumerable: false, configurable: true };
    },
    // An assignment on Window or Window.prototype may shadow a name. The
    // named properties object itself does not store expandos for DOM names.
    defineProperty(target, key, descriptor) {
      return Reflect.has(target, key) && Reflect.defineProperty(target, key, descriptor);
    },
    deleteProperty(target, key) { return Reflect.has(target, key) && Reflect.deleteProperty(target, key); },
    setPrototypeOf(target, proto) { return Reflect.getPrototypeOf(target) === proto; },
    preventExtensions() { return false; },
  });
}

function updateFrameProperties(list: FrameList, document: Document): void {
  // Indexed children are own properties. Their browsing-context names live below Window.prototype.
  const properties = new Map<string, FrameWindow>();
  list.namedWindows.clear();
  for (const [node, window] of list.windows) {
    if (rootOf(node) !== document) continue;
    properties.set(String(properties.size), window);
    const name = list.names.get(node)?.value;
    if (name && !list.namedWindows.has(name)) list.namedWindows.set(name, window);
  }
  for (const [key, get] of list.properties) {
    if (Object.getOwnPropertyDescriptor(list.global, key)?.get === get) delete list.global[key];
  }
  list.properties.clear();
  for (const [key, window] of properties) {
    if (Object.hasOwn(list.global, key)) continue;
    const get = () => window;
    Object.defineProperty(list.global, key, { get, configurable: true, enumerable: true });
    list.properties.set(key, get);
  }
}

function frameURL(value: string, base: string): { href: string; origin: string; username: string; password: string } | null {
  const URL = (globalThis as { URL?: new (value: string, base: string) =>
    { href: string; origin: string; username: string; password: string } }).URL;
  try { return URL ? new URL(value, base) : null; } catch { return null; }
}

function navigateFrame(frame: HTMLIFrameElement, connected: boolean): void {
  const document = frame.ownerDocument;
  const state = documents.get(document)!;
  const list = state.frames;
  if (!list || !frame.isConnected) return;
  if (connected ? list.windows.has(frame) : !list.windows.has(frame)) return;
  if (connected) list.names.set(frame, { value: frame.getAttribute("name") ?? "" });
  list.loads.get(frame)?.abort();
  const controller = new AbortController();
  list.loads.set(frame, controller);
  const active = () => list.loads.get(frame) === controller;
  const base = document.baseURI;
  const inline = frame.getAttribute("srcdoc");
  const src = frame.getAttribute("src")?.trim() || "about:blank";
  const target = inline !== null ? "about:srcdoc" : src === "about:blank" ? src : frameURL(src, base)?.href;
  const serviceBase = documentServiceBase(document);
  const origin = frameURL(serviceBase, base)?.origin;
  const allowed = (url: string) => {
    const parsed = frameURL(url, base);
    return parsed && parsed.origin === origin && /^https?:/.test(parsed.href) && !parsed.username && !parsed.password;
  };
  const opaque = frame.hasAttribute("sandbox") ||
    (target !== undefined && inline === null && target !== "about:blank" && !allowed(target));
  const install = (url: string, quirks: QuirksMode, denied: boolean, reuse = false) => {
    const engineBase = /^https?:/.test(url) ? url : /^https?:/.test(base) ? base : serviceBase;
    const content = list.attach(nodeId(frame), frame, engineBase, url, quirks, denied, reuse);
    list.windows.set(frame, content.window);
    list.children.delete(frame);
    if (!denied) {
      const child = content.window.document;
      const state = documents.find(child);
      if (state) {
        state.frameOwner = frame;
        state.windowFocused = documents.get(document)!.windowFocused;
        state.windowVisible = documents.get(document)!.windowVisible;
        list.children.set(frame, child);
      }
    }
    if (!denied && !reuse) {
      const name = list.names.get(frame)!;
      Object.defineProperty(content.window, "name", {
        configurable: true, enumerable: true,
        get: () => name.value,
        set: value => {
          name.value = String(value);
          if (list.names.get(frame) === name) updateFrameProperties(list, document);
        },
      });
    }
    if (denied) { list.initial.delete(frame); list.opaque.add(frame); } else list.opaque.delete(frame);
    updateFrameProperties(list, document);
    return content;
  };
  const finish = () => {
    if (!active()) return;
    try { dispatchTrustedEvent(frame, new Event("load")); }
    finally {
      if (active()) list.loads.delete(frame);
      completeDocument(document);
    }
  };
  if (connected || opaque) install("about:blank", 2, opaque);
  if (connected && !opaque && target === "about:blank") { finish(); return; }
  if (connected && !opaque) list.initial.add(frame);
  state.frameNetwork!.post(() => {
    if (!active()) return;
    void (async () => {
      try {
        if (opaque) return;
        const reuse = list.initial.has(frame);
        if (target === "about:blank") { install(target, 2, false); return; }
        if (target === undefined) {
          list.initial.delete(frame);
          install("about:blank#blocked", 2, false, reuse);
          return;
        }
        let url = target;
        let html = inline;
        if (html === null) {
          const response = await state.frameNetwork!.fetch(url, { signal: controller.signal });
          if (!active()) return;
          if (!response.ok || !allowed(response.url) ||
              response.headers.get("content-type")?.split(";")[0].trim().toLowerCase() !== "text/html") {
            controller.abort();
            install("about:blank", 2, true);
            return;
          }
          url = response.url;
          html = await response.text();
        }
        if (!active()) return;
        const parsed = state.bindings!.parseHtml!(html);
        list.initial.delete(frame);
        const content = install(url, parsed.quirksMode, false, reuse);
        await content.write!(parsed, active);
      } catch (error) {
        if (active()) {
          install("about:blank", 2, true);
          if (error instanceof Error && error.name !== "TypeError") (list.global.reportError as Function)?.(error);
        }
      } finally { finish(); }
    })();
  });
}

function connectFrame(frame: HTMLIFrameElement): void { navigateFrame(frame, true); }

function disconnectFrame(frame: HTMLIFrameElement): void {
  const document = frame.ownerDocument;
  const list = documents.find(document)?.frames;
  if (!list?.windows.delete(frame)) return;
  list.children.delete(frame);
  list.loads.get(frame)?.abort();
  list.loads.delete(frame);
  list.names.delete(frame);
  list.opaque.delete(frame);
  list.initial.delete(frame);
  list.detach(nodeId(frame));
  updateFrameProperties(list, document);
  completeDocument(document);
}

/** Connect the replayed tree before running entry scripts. */
export function installFrames(global: Record<PropertyKey, unknown>, document: Document,
  attach: FrameList["attach"], detach: FrameList["detach"], dimension?: (width: boolean) => number): void {
  if (dimension) {
    for (const key of ["innerWidth", "innerHeight"]) Object.defineProperty(global, key, {
      get: () => dimension(key === "innerWidth"), configurable: true, enumerable: true,
      set: value => Object.defineProperty(global, key, { value, writable: true, configurable: true, enumerable: true }),
    });
  }
  const list: FrameList = {
    global, attach, detach, tabFocus, menuEdit, children: new Map(),
    windowState: (focused, visible, notify, time) => applyWindowState(document, focused, visible, notify, time),
    setFocus: (next, preventScroll, time, silentBlur, silentFocus, anyElement) =>
      setLocalFocus(document, next, preventScroll, time, silentBlur, silentFocus, anyElement),
    windowEvent: (type, time) => {
      const view = documents.get(document)!.view;
      if (view) dispatchTrustedEvent(view, new FocusEvent(type), time);
    },
    windows: new Map(), names: new Map(), properties: new Map(), namedWindows: new Map(), loads: new Map(), opaque: new Set(), initial: new Set(),
  };
  documents.get(document)!.frames = list;
  // A native window already has a focus() that raises it.
  const raise = global.focus as (() => void) | undefined;
  const methods = {
    focus() { raise?.(); focusWindow(document); },
    // Chromium's window.blur() does nothing.
    blur() {},
  };
  Object.defineProperties(global, {
    focus: { value: methods.focus, writable: true, configurable: true, enumerable: true },
    blur: { value: methods.blur, writable: true, configurable: true, enumerable: true },
    frames: { get: () => global, configurable: true, enumerable: true },
    length: { get: () => list.properties.size, configurable: true, enumerable: true },
  });
  for (const node of shadowIncludingDescendants(document)) {
    if (implementsNode(node, HTMLIFrameElement)) connectFrame(node);
  }
}

export class HTMLIFrameElement extends HTMLElement {
  get contentWindow(): FrameWindow | null { return documents.find(this.ownerDocument)?.frames?.windows.get(this) ?? null; }
  get contentDocument(): Document | null { return documents.find(this.ownerDocument)?.frames?.opaque.has(this) ? null : this.contentWindow?.document ?? null; }
  override [attributeChanged](name: string, oldValue?: string | null): void {
    super[attributeChanged](name, oldValue);
    if (name === "srcdoc" || name === "sandbox" || (name === "src" && !this.hasAttribute("srcdoc"))) navigateFrame(this, false);
  }
}
reflect(HTMLIFrameElement.prototype, { src: "src", srcdoc: "srcdoc", name: "name", width: "width", height: "height", allow: "allow" });
reflect(HTMLIFrameElement.prototype, { allowFullscreen: "allowfullscreen" }, true);

export class HTMLUnknownElement extends HTMLElement {}

export class HTMLBRElement extends HTMLElement { declare clear: string; }
reflect(HTMLBRElement.prototype, { clear: "clear" });

export function resolvedURL(element: Element, attribute: string): string {
  const raw = element.getAttribute(attribute);
  if (raw === null) return "";
  const URL = (globalThis as { URL?: new (url: string, base: string) => { href: string } }).URL;
  try { return URL === undefined ? raw : new URL(raw, element.ownerDocument.baseURI).href; }
  catch { return raw; }
}

export class HTMLCanvasElement extends HTMLElement {
  #dimension(name: string, fallback: number): number {
    const raw = this.getAttribute(name);
    const parsed = raw?.match(/^[\t\n\f\r ]*\+?(\d+)/)?.[1];
    const value = parsed === undefined ? NaN : Number(parsed);
    return value <= 0x7fff_ffff ? value : fallback;
  }
  #setDimension(name: string, value: number, fallback: number): void {
    const width = Number(value) >>> 0;
    this.setAttribute(name, String(width <= 0x7fff_ffff ? width : fallback));
  }

  get width(): number { return this.#dimension("width", 300); }
  set width(value: number) { this.#setDimension("width", value, 300); }
  get height(): number { return this.#dimension("height", 150); }
  set height(value: number) { this.#setDimension("height", value, 150); }

  override [attributeChanged](name: string, oldValue?: string | null): void {
    super[attributeChanged](name, oldValue);
    if (name === "width" || name === "height") resizeCanvas(this);
  }

  getContext(kind: string, _attributes?: object | null): CanvasRenderingContext2D | null { return canvasContext(this, kind); }
  toDataURL(type?: string, quality?: number): string { return canvasDataURL(this, type, quality); }
  toBlob(callback: (blob: object | null) => void, type?: string, quality?: number): void {
    canvasToBlob(this, callback, type, quality);
  }
}
Object.defineProperty(HTMLCanvasElement.prototype, Symbol.toStringTag, { value: "HTMLCanvasElement", configurable: true });

export function documentJournal(node: Document): Journal { return journalFor(node)!; }

export function canvasJournal(node: HTMLCanvasElement | Document): Journal | null {
  return journalFor(node);
}

const imageSourceChanged: unique symbol = sharedSymbol("document.imageSourceChanged") as typeof imageSourceChanged;
const finishImage: unique symbol = sharedSymbol("document.finishImage") as typeof finishImage;

export class HTMLImageElement extends HTMLElement {
  #generation = 0;
  #status: "empty" | "pending" | "loaded" | "failed" = "empty";
  #width = 0;
  #height = 0;
  #decode?: ReturnType<typeof Promise.withResolvers<void>>;

  get src(): string { return resolvedURL(this, "src"); }
  set src(value: string) { this.setAttribute("src", value); }
  get currentSrc(): string { return this.#status === "loaded" || this.#status === "failed" ? this.src : ""; }
  get complete(): boolean { return this.#status !== "pending" || this.getAttribute("src") === ""; }
  get naturalWidth(): number { return this.#width; }
  get naturalHeight(): number { return this.#height; }
  /** Where it is in the window, in whole pixels. */
  get x(): number { return this.#place()[0]; }
  get y(): number { return this.#place()[1]; }
  get width(): number { return this.#dimension("width", this.naturalWidth); }
  set width(value: number) { this.setAttribute("width", String(Number(value) >>> 0)); }
  get height(): number { return this.#dimension("height", this.naturalHeight); }
  set height(value: number) { this.setAttribute("height", String(Number(value) >>> 0)); }

  #place(): [x: number, y: number] {
    const [box] = hasLayout(this) ? nativeRead(this, 2) as Rect[] : [];
    return box === undefined ? [0, 0] : [Math.floor(box.x), Math.floor(box.y)];
  }

  #dimension(name: string, intrinsic: number): number {
    const parsed = this.getAttribute(name)?.match(/^[\t\n\f\r ]*\+?(\d+)/)?.[1];
    return parsed === undefined ? intrinsic : Number(parsed) >>> 0;
  }

  async decode(): Promise<void> {
    if (this.#status === "loaded") return;
    if (this.#status !== "pending" || this.getAttribute("src") === "") {
      fail("EncodingError", "The image could not be decoded");
    }
    if (this.#decode === undefined) {
      this.#decode = Promise.withResolvers<void>();
      // The resource completion reaches this element through a weak node ID lookup.
      const tracker = journalFor(this)?.nodes;
      if (tracker !== undefined) (tracker.decodingImages ??= new Set()).add(this);
    }
    await this.#decode.promise;
  }

  #takeDecode() {
    const pending = this.#decode;
    if (pending !== undefined) {
      this.#decode = undefined;
      journalFor(this)?.nodes?.decodingImages?.delete(this);
    }
    return pending;
  }

  [imageSourceChanged](): void {
    this.#generation = (this.#generation + 1) >>> 0;
    this.#status = this.hasAttribute("src") ? "pending" : "empty";
    this.#width = 0;
    this.#height = 0;
    this.#takeDecode()?.reject(new DOMException("The image source changed", "EncodingError"));
  }

  [finishImage](generation: number, size: readonly [number, number] | null): boolean {
    if (generation !== this.#generation || this.#status !== "pending") return false;
    const pending = this.#takeDecode();
    if (size === null) {
      this.#status = "failed";
      pending?.reject(new DOMException("The image could not be decoded", "EncodingError"));
    } else {
      this.#status = "loaded";
      [this.#width, this.#height] = size;
      pending?.resolve();
    }
    dispatchTrustedEvent(this, new Event(size === null ? "error" : "load"));
    return true;
  }

  override [attributeChanged](name: string, oldValue?: string | null): void {
    super[attributeChanged](name, oldValue);
    if (name === "src") this[imageSourceChanged]();
  }
}

/** A canvas whose bitmap is lost. One that comes `back` is blank and has its first state. */
export function dispatchCanvasLost(document: Document, id: number, back = false): void {
  const journal = journalFor(document);
  if (journal === null) return;
  const node = nodeById(journal, id);
  if (implementsNode(node, HTMLCanvasElement) && node.ownerDocument === document) {
    if (!dispatchTrustedEvent(node, new Event("contextlost", { cancelable: true })) || !back) return;
    resizeCanvas(node);
    dispatchTrustedEvent(node, new Event("contextrestored"));
  }
}

export function dispatchImageResult(document: Document, id: number, generation: number,
                                    size: readonly [number, number] | null): boolean {
  const journal = journalFor(document);
  if (journal === null) return false;
  const node = nodeById(journal, id);
  return implementsNode(node, HTMLImageElement) && node.ownerDocument === document && node[finishImage](generation, size);
}

Object.defineProperty(HTMLImageElement.prototype, Symbol.toStringTag, { value: "HTMLImageElement", configurable: true });
reflect(HTMLImageElement.prototype, { name: "name", alt: "alt", srcset: "srcset", sizes: "sizes", loading: "loading", crossOrigin: "crossorigin" });

/** Its address and the parts of that are in html-elements.ts. */
export class HTMLAnchorElement extends HTMLElement {
  declare href: string;
  get text(): string { return this.textContent ?? ""; }
  set text(value: string) { this.textContent = value; }
}
reflect(HTMLAnchorElement.prototype, { target: "target", download: "download", rel: "rel", name: "name", hreflang: "hreflang", type: "type", coords: "coords", charset: "charset", shape: "shape", rev: "rev" });

const parserInsertedScripts = shared("document.parserInsertedScripts", () => new WeakSet<HTMLScriptElement>());

export class HTMLScriptElement extends HTMLElement {
  get src(): string { return resolvedURL(this, "src"); }
  set src(value: string) { this.setAttribute("src", value); }
  override [attributeChanged](name: string, oldValue?: string | null): void {
    super[attributeChanged](name, oldValue);
    if (name === "src" && this.isConnected && !parserInsertedScripts.has(this)) {
      documents.find(this.ownerDocument)?.loadScript?.(this);
    }
  }
}
reflect(HTMLScriptElement.prototype, { type: "type", integrity: "integrity", crossOrigin: "crossorigin" });
reflect(HTMLScriptElement.prototype, { async: "async", defer: "defer", noModule: "nomodule" }, true);

/** Notes which classic script runs now, and returns the one before. As in Chromium, one in a shadow tree is none. */
export function noteRunning(document: Document, script: HTMLScriptElement | null): HTMLScriptElement | null {
  const state = documents.get(document)!, before = state.currentScript ?? null;
  state.currentScript = script !== null && implementsNode(script.getRootNode(), ShadowRoot) ? null : script;
  return before;
}

export function installScriptLoader(document: Document, load: (script: HTMLScriptElement) => void): void {
  documents.get(document)!.loadScript = load;
}

const ordinaryHtmlElements = new Set(`abbr address area article aside audio b base bdi bdo big blockquote
  body br canvas caption center cite code col colgroup data datalist dd del details dfn dialog div dl dt em embed
  fieldset figcaption figure font footer frame frameset h1 h2 h3 h4 h5 h6 head header hgroup hr html i ins kbd label
  legend li link main map mark menu meta meter nav nobr noembed noframes noscript object ol optgroup output p param
  picture plaintext pre progress q rb rp rt rtc ruby s samp script search section slot small source span strike strong
  style sub summary sup table tbody td th thead time tr track tt u ul var video wbr xmp`.split(/\s+/));
const htmlElementTypes = new Map<string, typeof HTMLElement>([
  ["input", HTMLInputElement], ["textarea", HTMLTextAreaElement], ["option", HTMLOptionElement],
  ["br", HTMLBRElement], ["dialog", HTMLDialogElement],
  ["select", HTMLSelectElement], ["button", HTMLButtonElement], ["form", HTMLFormElement], ["label", HTMLLabelElement], ["iframe", HTMLIFrameElement],
  ["a", HTMLAnchorElement], ["canvas", HTMLCanvasElement], ["img", HTMLImageElement], ["script", HTMLScriptElement], ["style", HTMLStyleElement], ["link", HTMLLinkElement],
]);
const elementInterfaces = new Set<Function>();

/** Puts an interface on every window that is not one of an element. */
export function exposeInterface(type: Function): void { elementInterfaces.add(type); }

/** Makes `type` the interface of HTML elements with these local names and exposes it on windows. */
export function defineElementInterface(type: typeof HTMLElement, ...localNames: string[]): void {
  for (const name of localNames) htmlElementTypes.set(name, type);
  elementInterfaces.add(type);
  Object.defineProperty(type.prototype, Symbol.toStringTag, { value: type.name, configurable: true });
  builtinInterfaces = undefined;
}

/** Marks the nodes above one that reacts, so that a change to any of them looks for it. */
function controlMoved(node: HTMLElement, out = false): void {
  formHooks.moved(node);
  if (!customElementsActive.enabled) return;
  if (isFormAssociated(node)) associationHooks.check(node);
  else if (out && implementsNode(node, HTMLFormElement)) associationHooks.formRemoved(node);
}

export function noteControl(control: Element): void {
  nodeState(control).reacts = true;
  if (control.parentNode !== null) noteReacting(control.parentNode);
}

function noteReacting(parent: Node): void {
  for (let node: Node | null = parent; node !== null;) {
    const state = nodeState(node);
    if (state.reacts) return;
    state.reacts = true;
    node = state.parent ?? state.host ?? null;
  }
}

/** The scripts and frames that `treeChanged` found in what an edit inserts. */
let toStart: (HTMLScriptElement | HTMLIFrameElement)[] = [];

/**
 * Runs the inserted scripts and loads the inserted frames. A script can change
 * the tree, so an edit does this last, with all of its nodes in place and its
 * mutation record queued.
 */
function startInserted(): void {
  if (toStart.length === 0) return;
  const nodes = toStart;
  toStart = [];
  for (const node of nodes) {
    if (implementsNode(node, HTMLIFrameElement)) connectFrame(node);
    else if (node.isConnected && !parserInsertedScripts.has(node)) documents.find(node.ownerDocument)?.loadScript?.(node);
  }
}

function treeChanged(parent: Node, child: Node, inserted: boolean): void {
  const owner = ownerOf(parent);
  documents.get(owner)!.windowElements = undefined;
  if (nodeState(parent).editable) updateEditability(child, inserted);
  selectionTreeChanged(owner);
  if (made.selects) {
    for (let node: Node | null = parent; node !== null; node = node.parentNode) {
      if (implementsNode(node, HTMLSelectElement)) {
        node.childChanged(child, inserted);
        break;
      }
    }
  }
  const reacts = customElementsActive.enabled || nodeState(child).reacts;
  if (inserted) {
    if (feedsSlots(nodeState(parent))) insertedIntoSlots(parent, child);
    // A framework builds its tree from the leaves up, so each node would be
    // visited again for every one above it.
    if (!reacts) return;
    const connected = customElementsActive.enabled && child.isConnected;
    if (implementsNode(child, HTMLInputElement)) {
      child.syncRadioGroup();
      syncControl(child, "new");
    }
    syncParts(child);
    if (implementsNode(child, HTMLStyleElement)) syncStyleText(child);
    if (implementsNode(child, HTMLLinkElement)) syncLinkSheet(child);
    if (implementsNode(child, HTMLScriptElement) || implementsNode(child, HTMLIFrameElement)) toStart.push(child);
    customElementInserted(child, connected);
    if (implementsNode(child, HTMLElement)) controlMoved(child);
    for (const node of shadowIncludingDescendants(child)) {
      if (implementsNode(node, HTMLInputElement)) {
        if (node.type === "radio") node.syncRadioGroup();
        else syncControl(node, "new");
      }
      syncParts(node);
      if (implementsNode(node, HTMLStyleElement)) syncStyleText(node);
      if (implementsNode(node, HTMLLinkElement)) syncLinkSheet(node);
      if (implementsNode(node, HTMLScriptElement) || implementsNode(node, HTMLIFrameElement)) toStart.push(node);
      customElementInserted(node, connected);
      if (implementsNode(node, HTMLElement)) controlMoved(node);
    }
  } else {
    const modals = documents.find(ownerOf(parent))?.modalDialogs;
    if (modals?.length) {
      for (const dialog of [...modals]) if (shadowIncludingContains(child, dialog)) leaveModal(dialog);
    }
    if (feedsSlots(nodeState(parent))) removedFromSlots(parent, child);
    const parentConnected = customElementsActive.enabled && parent.isConnected;
    if (implementsNode(child, HTMLIFrameElement)) disconnectFrame(child);
    if (isSheetOwner(child)) removeSheet(child);
    customElementRemoved(child, parentConnected);
    if (reacts && implementsNode(child, HTMLElement)) controlMoved(child, true);
    if (reacts) for (const node of shadowIncludingDescendants(child)) {
      if (implementsNode(node, HTMLIFrameElement)) disconnectFrame(node);
      if (isSheetOwner(node)) removeSheet(node);
      customElementRemoved(node, parentConnected);
      if (implementsNode(node, HTMLElement)) controlMoved(node, true);
    }
    const document = ownerOf(parent);
    const state = documents.get(document)!;
    popoverHooks.removed(document, child);
    state.inputDetached?.(child);
    const active = state.active;
    if (active !== null && shadowIncludingContains(child, active)) {
      finishComposition(document);
      state.focusRevision++;
      state.active = null;
      stateOn(active, ElementState.Focus | ElementState.FocusVisible, false);
      for (const host of focusHosts(active)) stateOn(host, ElementState.Focus, false);
      changeStateChain(state.focusChain, [], ElementState.FocusWithin);
      state.focusChain = [];
      publishSelection(document);
    }
  }
}

// DOM's slot assignment. vellium-dom computes it and sends each slot's
// assigned nodes to the engine whenever they change.

type SlotState = { assigned: Node[]; manual: Node[] };
/** Whether an edit of the node's children can change what a slot has. */
function feedsSlots(state: NodeState): boolean { return made.shadows || state.shadow !== undefined; }

const slotStates = shared("document.slotStates", () => new WeakMap<Element, SlotState>());
const noSlotState: SlotState = { assigned: [], manual: [] };

function slotState(slot: HTMLSlotElement): SlotState {
  let state = slotStates.get(slot);
  if (state === undefined) slotStates.set(slot, state = { assigned: [], manual: [] });
  return state;
}

function isSlottable(node: Node): node is Element | Text {
  return implementsNode(node, Element) || implementsNode(node, Text);
}

/** The slots of a tree in tree order. A shadow root keeps them until a slot moves. */
function slotsIn(root: Node): HTMLSlotElement[] {
  const collect = () => [root, ...knownDescendants(root)].filter((node): node is HTMLSlotElement => implementsNode(node, HTMLSlotElement));
  return implementsNode(root, ShadowRoot) ? shadowState(root).slots ??= collect() : collect();
}

function slotName(slot: Element): string { return slot.getAttributeNS(null, "name") ?? ""; }

/** DOM's "find a slot". */
function findSlot(slottable: Node, open = false): HTMLSlotElement | null {
  const parent = nodeState(slottable).parent;
  const shadow = parent === null ? undefined : nodeState(parent).shadow;
  if (shadow === undefined) return null;
  const state = shadowState(shadow);
  if (open && state.mode !== "open") return null;
  if (state.slotAssignment === "manual") {
    return slotsIn(shadow).find(slot => (slotStates.get(slot) ?? noSlotState).manual.includes(slottable)) ?? null;
  }
  const name = state.slotNameOf?.(slottable) ?? (implementsNode(slottable, Element) ? slottable.getAttributeNS(null, "slot") ?? "" : "");
  return slotsIn(shadow).find(slot => slotName(slot) === name) ?? null;
}

/** DOM's "find slottables". */
function findSlottables(slot: HTMLSlotElement): Node[] {
  const root = rootOf(slot);
  const host = nodeState(root).host;
  if (host === undefined) return [];
  if (shadowState(root as ShadowRoot).slotAssignment === "manual") {
    return slotState(slot).manual.filter(node => nodeState(node).parent === host);
  }
  return childrenOf(host).filter(child => isSlottable(child) && findSlot(child) === slot);
}

/** DOM's "find flattened slottables". */
function findFlattenedSlottables(slot: HTMLSlotElement): Node[] {
  if (nodeState(rootOf(slot)).host === undefined) return [];
  const slottables = findSlottables(slot);
  const nodes = slottables.length !== 0 ? slottables : childrenOf(slot).filter(isSlottable);
  return nodes.flatMap(node => implementsNode(node, HTMLSlotElement) && nodeState(rootOf(node)).host !== undefined ?
    findFlattenedSlottables(node) : [node]);
}

/** No script can listen at the slots of an element's own parts. */
function slotChanged(slot: Node): void {
  const root = rootOf(slot);
  if (!implementsNode(root, ShadowRoot) || shadowState(root).slotNameOf === undefined) signalSlotChange(slot);
}

/** DOM's "assign slottables". */
function assignSlottables(slot: HTMLSlotElement): void {
  const slottables = findSlottables(slot);
  const state = slotState(slot);
  const previous = state.assigned;
  if (slottables.length === previous.length && slottables.every((node, index) => node === previous[index])) return;
  slotChanged(slot);
  state.assigned = slottables;
  for (const node of previous) {
    if (nodeState(node).assignedSlot === slot && !slottables.includes(node)) nodeState(node).assignedSlot = null;
  }
  for (const node of slottables) nodeState(node).assignedSlot = slot;
  const journal = journalFor(slot);
  if (journal !== null) {
    const id = nodeId(slot);
    journal.record(Opcode.AssignSlot, id, 0, 0);
    for (const node of slottables) journal.record(Opcode.AssignSlot, id, nodeId(node), 0);
  }
}

/** What assignSlottables() does when the host's last child is all that is new. */
function appendToSlot(slot: HTMLSlotElement, child: Node): void {
  slotChanged(slot);
  slotState(slot).assigned.push(child);
  nodeState(child).assignedSlot = slot;
  journalFor(slot)?.record(Opcode.AssignSlot, nodeId(slot), nodeId(child), 0);
}

function assignSlottablesForTree(root: Node): void {
  for (const slot of slotsIn(root)) assignSlottables(slot);
}

function assignASlot(slottable: Node): void {
  const slot = findSlot(slottable);
  if (slot !== null) assignSlottables(slot);
}

function hasSlot(node: Node): boolean {
  return implementsNode(node, HTMLSlotElement) || [...knownDescendants(node)].some(child => implementsNode(child, HTMLSlotElement));
}

/** DOM's insertion steps for slots: the node's own slot, an emptied slot's fallback, and moved slots. */
function insertedIntoSlots(parent: Node, child: Node): void {
  const shadow = nodeState(parent).shadow;
  if (shadow !== undefined && shadowState(shadow).slotAssignment === "named" && isSlottable(child)) {
    const slot = findSlot(child);
    // A child that takes a slot by its place can push another one out.
    if (slot !== null && shadowState(shadow).slotNameOf && slotName(slot) !== "") assignSlottablesForTree(shadow);
    else if (slot !== null && childrenOf(parent).at(-1) === child && !nodeState(child).assignedSlot) appendToSlot(slot, child);
    else if (slot !== null) assignSlottables(slot);
  }
  const root = rootOf(parent);
  if (!implementsNode(root, ShadowRoot)) return;
  if (implementsNode(parent, HTMLSlotElement) && slotState(parent).assigned.length === 0) slotChanged(parent);
  if (hasSlot(child)) {
    shadowState(root).slots = undefined;
    assignSlottablesForTree(root);
  }
}

function removedFromSlots(parent: Node, child: Node): void {
  const assigned = nodeState(child).assignedSlot;
  if (assigned) {
    const own = rootOf(assigned);
    // Another child can take the place of the one that went.
    if (implementsNode(own, ShadowRoot) && shadowState(own).slotNameOf && slotName(assigned) !== "") assignSlottablesForTree(own);
    else assignSlottables(assigned);
  }
  const root = rootOf(parent);
  if (!implementsNode(root, ShadowRoot)) return;
  if (implementsNode(parent, HTMLSlotElement) && slotState(parent).assigned.length === 0) slotChanged(parent);
  if (hasSlot(child)) {
    shadowState(root).slots = undefined;
    assignSlottablesForTree(root);
    assignSlottablesForTree(child);
  }
}

/** The attribute change steps of slottables' `slot` and of slots' `name`. */
function slotAttributeChanged(element: Element, name: string, oldValue: string | null, value: string | null): void {
  if (name !== "slot" && name !== "name" || (oldValue ?? "") === (value ?? "")) return;
  if (name === "slot") {
    const assigned = nodeState(element).assignedSlot;
    if (assigned) assignSlottables(assigned);
    assignASlot(element);
  } else if (name === "name" && implementsNode(element, HTMLSlotElement)) {
    const root = rootOf(element);
    if (implementsNode(root, ShadowRoot)) assignSlottablesForTree(root);
  }
}

type AssignedNodesOptions = { flatten?: boolean } | null;

export class HTMLSlotElement extends HTMLElement {
  declare name: string;

  assignedNodes(options?: AssignedNodesOptions): Node[] {
    return options?.flatten ? findFlattenedSlottables(this) : [...(slotStates.get(this) ?? noSlotState).assigned];
  }

  assignedElements(options?: AssignedNodesOptions): Element[] {
    return this.assignedNodes(options).filter((node): node is Element => implementsNode(node, Element));
  }

  /** Manual slot assignment: the slot's assigned nodes are these, while they are its host's children. */
  assign(...nodes: (Element | Text)[]): void {
    for (const node of nodes) {
      if (!implementsNode(node, Element) && !implementsNode(node, Text)) {
        throw new TypeError("Failed to execute 'assign' on 'HTMLSlotElement': The provided value is not of type '(Element or Text)'.");
      }
    }
    const state = slotState(this);
    for (const node of state.manual) nodeState(node).manualSlot = null;
    const assigned = new Set<Node>();
    const losing = new Set<HTMLSlotElement>();
    for (const node of nodes) {
      const previous = nodeState(node).manualSlot;
      if (previous && previous !== this) {
        const list = slotState(previous).manual;
        list.splice(list.indexOf(node), 1);
        losing.add(previous);
      }
      nodeState(node).manualSlot = this;
      assigned.add(node);
    }
    const manual = [...assigned];
    // Like Chromium, a changed manual assignment signals the slot, and a slot
    // that loses nodes to it signals and reassigns its own tree too.
    if (manual.length !== state.manual.length || manual.some((node, index) => node !== state.manual[index])) {
      signalSlotChange(this);
    }
    state.manual = manual;
    const root = rootOf(this);
    assignSlottablesForTree(root);
    for (const slot of losing) {
      signalSlotChange(slot);
      if (rootOf(slot) !== root) assignSlottablesForTree(rootOf(slot));
    }
  }
}
reflect(HTMLSlotElement.prototype, { name: "name" });
Object.defineProperty(HTMLSlotElement.prototype, Symbol.toStringTag, { value: "HTMLSlotElement", configurable: true });
htmlElementTypes.set("slot", HTMLSlotElement);

const templateContents = shared("document.templateContents", () => new WeakMap<TemplateElement, DocumentFragment>());

export class HTMLTemplateElement extends HTMLElement {
  get content(): DocumentFragment | undefined { return templateContents.get(this); }
}
Object.defineProperty(HTMLTemplateElement.prototype, Symbol.toStringTag, { value: "HTMLTemplateElement", configurable: true });
type TemplateElement = HTMLTemplateElement;
const TemplateElement = HTMLTemplateElement;

/** The nonce that a script gave an element does not show in its attribute, which counts again once it changes. */
const givenNonces = new WeakMap<Element, { nonce: string; attribute: string | null }>();
function holdNonce(prototype: object): void {
  Object.defineProperty(prototype, "nonce", {
    configurable: true, enumerable: true,
    get(this: Element) {
      const given = givenNonces.get(this), attribute = this.getAttribute("nonce");
      return given !== undefined && given.attribute === attribute ? given.nonce : attribute ?? "";
    },
    set(this: Element, value: unknown) { givenNonces.set(this, { nonce: String(value), attribute: this.getAttribute("nonce") }); },
  });
}
holdNonce(HTMLElement.prototype);

export class SVGElement extends Element {
  declare tabIndex: number;
  declare focus: HTMLElement["focus"];
  declare blur: () => void;

  /** The nearest `<svg>` above this element. Chromium also looks past HTML in a foreignObject. */
  get ownerSVGElement(): SVGSVGElement | null {
    for (let node = this.parentElement; node !== null; node = node.parentElement) {
      if (implementsNode(node, SVGSVGElement)) return node;
    }
    return null;
  }
  get viewportElement(): SVGElement | null { return this.ownerSVGElement; }
}
holdNonce(SVGElement.prototype);
// The other elements have text there.
Object.defineProperty(SVGElement.prototype, "className", {
  configurable: true, enumerable: true,
  get(this: SVGElement): SVGAnimatedString { return svgValue(this, "class", source => svgString(source, "class")); },
});

/** Reads a computed length, or 0 where there is none. */
const pixelsOf = (element: SVGElement, property: string) =>
  hasLayout(element) ? parseFloat(nativeRead(element, 4, { property, pseudo: null }) as string) || 0 : 0;

/** The values of an element that its SVG objects read. */
export function svgSource(element: SVGElement): SVGSource {
  return {
    attribute: (name, namespace) => element.getAttributeNS(namespace ?? null, name),
    write: (name, value) => element.setAttribute(name, value),
    computed: property => pixelsOf(element, property),
    viewport() {
      const outer = element.ownerSVGElement;
      if (outer !== null) {
        const { width, height } = outer.viewBox.baseVal;
        return width > 0 && height > 0 ? { width, height } : svgSize(outer);
      }
      return contentSize(element);
    },
  };
}

function clientSize(element: SVGElement): [number, number] {
  if (!hasLayout(element)) return [0, 0];
  const { clientWidth, clientHeight } = nativeRead(element, 3) as { clientWidth: number; clientHeight: number };
  return [clientWidth, clientHeight];
}

/** The size of the content of an outermost `<svg>`. */
function contentSize(element: SVGElement): { width: number; height: number } {
  const without = (size: number, ...sides: string[]) =>
    Math.max(sides.reduce((rest, side) => rest - pixelsOf(element, `padding-${side}`), size), 0);
  const [width, height] = clientSize(element);
  return { width: without(width, "left", "right"), height: without(height, "top", "bottom") };
}
const svgSize = (element: SVGSVGElement) =>
  element.ownerSVGElement === null ? contentSize(element) : { width: element.width.baseVal.value, height: element.height.baseVal.value };

/** What takes the coordinates in an element to those around it. */
function svgStep(element: SVGElement): Matrix4[] {
  const source = svgSource(element);
  if (!implementsNode(element, SVGSVGElement)) return [ownTransform(source)];
  const { width, height } = svgSize(element);
  const inner = viewBoxTransform(source, width, height);
  return element.ownerSVGElement === null ? [inner] :
    [ownTransform(source), translation(element.x.baseVal.value, element.y.baseVal.value, 0), inner];
}

/** What takes the corner of the content of an outermost `<svg>` to the window. A turn in depth does not count. */
function svgOnScreen(svg: SVGElement): Matrix4[] {
  let turn = identity4 as Matrix4;
  for (let node: Element | null = svg; node !== null; node = flatParentElement(node)) {
    const own = nativeRead(node, 4, { property: "transform", pseudo: null }) as string;
    if (own === "none" || own === "") continue;
    const { a, b, c, d } = new DOMMatrix(own).multiply(flatMatrix(turn));
    turn = [a, b, 0, 0, c, d, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1];
  }
  const [left, right, top, bottom] = ["left", "right", "top", "bottom"].map(side => pixelsOf(svg, `border-${side}-width`));
  // The middle of a box is the middle of what is around it once it is turned.
  const box = nativeRead(svg, 1) as Rect;
  const client = clientSize(svg);
  const [width, height] = [client[0] + left + right, client[1] + top + bottom];
  return [
    translation(box.x + box.width / 2, box.y + box.height / 2, 0), turn,
    translation(left + pixelsOf(svg, "padding-left") - width / 2, top + pixelsOf(svg, "padding-top") - height / 2, 0),
  ];
}
const flatMatrix = (m: Matrix4) => new DOMMatrix([m[0], m[1], m[4], m[5], m[12], m[13]]);

export class SVGGraphicsElement extends SVGElement {
  get transform(): SVGAnimatedTransformList { return svgValue(this, "transform", source => svgTransforms(source)); }
  getBBox(): DOMRect {
    return DOMRect.fromRect(nativeRead(this, 7) as Rect);
  }
  /** From the coordinates of the element to those of the nearest `<svg>` around it. */
  getCTM(): DOMMatrix {
    const steps = svgStep(this);
    for (let node = this.parentElement; node !== null && implementsNode(node, SVGElement); node = node.parentElement) {
      steps.unshift(...svgStep(node));
      if (implementsNode(node, SVGSVGElement)) break;
    }
    return svgMatrix(steps);
  }
  getScreenCTM(): DOMMatrix {
    const steps: Matrix4[] = [];
    let outermost: SVGElement = this;
    for (let node: Element | null = this; node !== null && implementsNode(node, SVGElement); node = node.parentElement) {
      steps.unshift(...svgStep(node));
      outermost = node;
    }
    if (hasLayout(outermost)) steps.unshift(...svgOnScreen(outermost));
    return svgMatrix(steps);
  }
}

const animated = createRecords<SVGElement, Map<string, object>>();
/** The object that a member of an SVG element gives, the same each time. */
export function svgValue<T extends object>(element: SVGElement, name: string, make: (source: SVGSource, element: never) => T): T {
  let values = animated.find(element);
  if (values === undefined) animated.set(element, values = new Map());
  let value = values.get(name);
  if (value === undefined) values.set(name, value = make(svgSource(element), element as never));
  return value as T;
}

export class SVGSVGElement extends SVGGraphicsElement {
  declare readonly x: SVGAnimatedLength;
  declare readonly y: SVGAnimatedLength;
  declare readonly width: SVGAnimatedLength;
  declare readonly height: SVGAnimatedLength;
  declare readonly viewBox: SVGAnimatedRect;
}

const svgElementTypes = new Map<string, typeof SVGElement>([["svg", SVGSVGElement]]);
/** Makes `type` the interface of SVG elements with these names and exposes it on windows. */
export function defineSVGInterface(type: typeof SVGElement, ...localNames: string[]): void {
  for (const name of localNames) svgElementTypes.set(name, type);
  elementInterfaces.add(type);
  Object.defineProperty(type.prototype, Symbol.toStringTag, { value: type.name, configurable: true });
}

function createElementObject(name: string, namespace: string | null, id: number, owner: Document, prefix: string | null = null,
                             override?: typeof HTMLElement): Element {
  if (namespace === SVG_NAMESPACE) {
    const type = svgElementTypes.get(name) ?? SVGElement;
    return new type(name, namespace, id, owner, prefix);
  }
  const Type = override ?? (namespace === HTML_NAMESPACE ? (name === "template" ? TemplateElement : htmlElementTypes.get(name) ??
    (ordinaryHtmlElements.has(name) || isValidCustomElementName(name) ? HTMLElement : HTMLUnknownElement)) : Element);
  internalElement = true;
  try {
    return new Type(name, namespace, id, owner, prefix);
  } finally {
    internalElement = false;
  }
}

function recordElement(document: Document, id: number, name: string, namespace: string | null): void {
  const { journal } = documents.get(document)!;
  if (journal === null) return;
  // The prefix is not for the engine.
  const known = elementName(name, namespace, null);
  if (known.journal !== journal.serial) {
    known.atom = journal.intern(AtomKind.Tag, name);
    known.namespaceAtom = namespace === null ? 0 : journal.intern(AtomKind.Namespace, namespace);
    known.journal = journal.serial;
  }
  journal.record(Opcode.CreateElement, id, known.atom, known.namespaceAtom);
}

/** Sets an attribute that only the engine sees, or removes it with null. */
export function engineAttribute(element: Element, name: string, value: string | null): void {
  const journal = journalFor(element);
  if (journal === null) return;
  matchVersion++;
  const atom = journal.intern(AtomKind.Attribute, name);
  if (value === null) journal.record(Opcode.RemoveAttr, nodeId(element), atom, 0);
  else journal.record(Opcode.SetAttr, nodeId(element), atom, value);
}

/**
 * Shows an element over the page that only the engine has, so that no script
 * and no selector query finds it. Returns what takes it away.
 */
export function showOverlay(document: Document, attributes: Record<string, string>, lines: readonly string[]): () => void {
  const journal = documents.get(document)!.journal!;
  const root = nodeId(document.documentElement!);
  const ids: number[] = [];
  const make = (): number => {
    const id = allocate(document);
    ids.push(id);
    recordElement(document, id, "vellium-overlay", HTML_NAMESPACE);
    return id;
  };
  const box = make();
  for (const [name, value] of Object.entries(attributes)) journal.record(Opcode.SetAttr, box, journal.intern(AtomKind.Attribute, name), value);
  for (const line of lines) {
    const row = make(), text = allocate(document);
    ids.push(text);
    journal.record(Opcode.SetAttr, row, journal.intern(AtomKind.Attribute, "style"), "display: block");
    journal.record(Opcode.CreateText, text, line, 0);
    journal.record(Opcode.Insert, row, text, 0);
    journal.record(Opcode.Insert, box, row, 0);
  }
  journal.record(Opcode.SetState, box, ElementState.PopoverOpen, ElementState.PopoverOpen);
  journal.record(Opcode.Insert, root, box, 0);
  return () => {
    if (documents.get(document)!.journal !== journal) return;
    journal.record(Opcode.Remove, root, box, 0);
    for (const id of ids) journal.release(id);
  };
}

/** Template contents belong to an inert document in browsers, which has no custom element registry. */
export function inTemplateContents(node: Node): boolean {
  let root = node;
  while (root.parentNode !== null) root = root.parentNode;
  return nodeState(root).templateContent === true;
}

/** "Create an element" with the synchronous custom elements flag set, for a defined autonomous element. */
function constructCustomElement(document: Document, definition: CustomElementDefinition, localName: string,
                                prefix: string | null): Element {
  try {
    const result: unknown = Reflect.construct(definition.constructor, []);
    if (!implementsNode(result, HTMLElement) || !nodes.has(result)) {
      throw new TypeError("The custom element constructor did not return an HTMLElement");
    }
    if (result.hasAttributes()) fail("NotSupportedError", "A newly constructed custom element must not have attributes");
    if (result.hasChildNodes()) fail("NotSupportedError", "A newly constructed custom element must not have children");
    if (result.parentNode !== null) fail("NotSupportedError", "A newly constructed custom element must not have a parent");
    if (result.ownerDocument !== document) fail("NotSupportedError", "A newly constructed custom element belongs to another document");
    if (result.localName !== localName) fail("NotSupportedError", "A newly constructed custom element has another local name");
    nodeState(result).name = elementName(localName, HTML_NAMESPACE, prefix);
    return result;
  } catch (error) {
    reportException(error);
    const element = document[createElementInternal](localName, HTML_NAMESPACE, prefix, HTMLUnknownElement);
    markFailed(element);
    return element;
  }
}

const createElementInternal: unique symbol = sharedSymbol("document.createElementInternal") as typeof createElementInternal;

export class Document extends ParentNode {
  constructor(journal: Journal | null = realmDocument === undefined ? new Journal() : journalFor(realmDocument), id = 0,
              quirks: QuirksMode = 0, allocator?: Allocator | null, html = false, contentType?: string) {
    super(id, NodeType.Document, null);
    let slots: Allocator | null = null;
    if (journal !== null) {
      slots = allocator ?? allocators.get(journal) ?? { nextSlot: 1 };
      allocators.set(journal, slots);
    }
    documents.set(this, {
      journal, quirks, allocator: slots, html, contentType: contentType ?? (html ? "text/html" : "application/xml"),
      view: null, active: null, tabStart: null, focusChain: [], focusRevision: 0, focusVisible: false,
      keyboardModality: true, focusedByPress: false, url: "about:blank", ready: "complete", sheetOwners: new Map(),
    });
  }

  get compatMode(): "CSS1Compat" | "BackCompat" { return documents.get(this)!.quirks === 2 ? "BackCompat" : "CSS1Compat"; }
  get contentType(): string { return documents.get(this)!.contentType; }
  get URL(): string { return documents.get(this)!.url; }
  get documentURI(): string { return this.URL; }
  // document.cookie presents the same empty jar as a browser with cookies disabled.
  get cookie(): string { return ""; }
  set cookie(_value: string) {}
  get readyState(): ReadyState { return documents.get(this)!.ready; }

  // The host reports window focus and occlusion through dispatchWindowState.
  // Documents without a window are neither focused nor visible.
  hasFocus(): boolean {
    const state = documents.get(this)!;
    if (state.view === null) return false;
    const path = ancestorsOfDocument(this);
    return documents.get(path[0])!.windowFocused !== false && path.slice(1).every(doc => {
      const owner = documents.get(doc)!.frameOwner!;
      return documents.get(owner.ownerDocument)!.active === owner && childDocument(owner) === doc;
    });
  }
  get visibilityState(): "visible" | "hidden" {
    const state = documents.get(this)!;
    return state.view === null || state.windowVisible === false ? "hidden" : "visible";
  }
  get hidden(): boolean { return this.visibilityState === "hidden"; }
  getSelection(): Selection | null {
    return documents.get(this)!.view === null ? null : scopedSelection(this, this);
  }

  get scrollingElement(): Element | null {
    return documents.get(this)!.quirks === 2 ? this.body : this.documentElement;
  }

  get activeElement(): Element | null {
    const active = documents.get(this)!.active;
    if (active === null) return this.body ?? this.documentElement;
    // Focus inside a shadow tree shows as its host.
    const candidate = retarget(active, this) as Element;
    return rootOf(candidate) === this ? candidate : null;
  }

  get adoptedStyleSheets(): CSSStyleSheet[] { return documentAdopted(this).array; }
  set adoptedStyleSheets(value: Iterable<CSSStyleSheet>) { documentAdopted(this).replace(value); }
  get defaultView(): EventTarget | null { return documents.get(this)!.view; }
  get styleSheets(): StyleSheetList {
    const state = documents.get(this)!;
    return state.styleSheets ??= styleSheetList(() => {
      const list: CSSStyleSheet[] = [];
      for (const node of knownDescendants(this)) if (isSheetOwner(node) && node.sheet !== null) list.push(node.sheet);
      return list;
    });
  }

  get documentElement(): Element | null { return this.firstElementChild; }
  get doctype(): DocumentType | null { return childrenOf(this).find((child) => implementsNode(child, DocumentType)) ?? null; }
  get head(): Element | null { return this.#htmlChild("head"); }
  get body(): Element | null { return this.#htmlChild("body") ?? this.#htmlChild("frameset"); }
  get scripts(): HTMLCollection<HTMLScriptElement> {
    return byTagNS(this, HTML_NAMESPACE, "script") as HTMLCollection<HTMLScriptElement>;
  }
  get currentScript(): HTMLScriptElement | null { return documents.get(this)!.currentScript ?? null; }
  /** The `dir` of the root element, if it is one of those that there are. */
  get dir(): string {
    const value = lowerAscii(this.documentElement?.getAttribute("dir") ?? "");
    return ["ltr", "rtl", "auto"].includes(value) ? value : "";
  }
  set dir(value: string) { this.documentElement?.setAttribute("dir", String(value)); }

  get images(): HTMLCollection<HTMLImageElement> {
    return byTagNS(this, HTML_NAMESPACE, "img") as HTMLCollection<HTMLImageElement>;
  }
  get forms(): HTMLCollection<HTMLFormElement> {
    return byTagNS(this, HTML_NAMESPACE, "form") as HTMLCollection<HTMLFormElement>;
  }
  get links(): HTMLCollection<HTMLElement> {
    const isLink = (element: Element) => element.namespaceURI === HTML_NAMESPACE && ["a", "area"].includes(element.localName) && element.hasAttribute("href");
    return collection(this, "links", isLink, ["a", "area"]) as HTMLCollection<HTMLElement>;
  }
  get anchors(): HTMLCollection<HTMLAnchorElement> {
    const isAnchor = (element: Element) => implementsNode(element, HTMLAnchorElement) && element.hasAttribute("name");
    return collection(this, "anchors", isAnchor, ["a"]) as HTMLCollection<HTMLAnchorElement>;
  }

  #titleElement(): Element | undefined {
    for (const node of knownDescendants(this)) {
      if (implementsNode(node, Element) && node.namespaceURI === HTML_NAMESPACE && node.localName === "title") return node;
    }
  }
  get title(): string {
    return (this.#titleElement()?.textContent ?? "").replace(/[\t\n\f\r ]+/g, " ").replace(/^ | $/g, "");
  }
  set title(value: string) {
    let title = this.#titleElement();
    if (title === undefined) {
      const head = this.head;
      if (head === null) return;
      title = this.createElement("title");
      head.appendChild(title);
    }
    title.textContent = String(value);
  }

  #htmlChild(name: string): Element | null {
    const root = this.documentElement;
    if (root?.namespaceURI !== HTML_NAMESPACE || root.localName !== "html") return null;
    return [...root.children].find((child) => child.namespaceURI === HTML_NAMESPACE && child.localName === name) ?? null;
  }

  createElement(name: string, _options?: unknown): Element {
    if (arguments.length === 0) throw new TypeError("createElement requires a name");
    const { html } = documents.get(this)!;
    const localName = html ? htmlName(String(name)) : validateLocalName(String(name), true);
    const namespace = html ? HTML_NAMESPACE : null;
    const definition = lookupDefinition(this, namespace, localName);
    if (definition !== null) return constructCustomElement(this, definition, localName, null);
    return this[createElementInternal](localName, namespace, null);
  }

  createElementNS(namespace: string | null, name: string, _options?: unknown): Element {
    if (arguments.length < 2) throw new TypeError("createElementNS requires namespace and name");
    namespace = namespace == null || namespace === "" ? null : String(namespace);
    const { prefix, localName } = qualifiedName(namespace, String(name));
    const definition = lookupDefinition(this, namespace, localName);
    if (definition !== null) return constructCustomElement(this, definition, localName, prefix);
    return this[createElementInternal](localName, namespace, prefix);
  }

  [createElementInternal](name: string, namespace: string | null, prefix: string | null, override?: typeof HTMLElement): Element {
    const id = !parsing && namespace === HTML_NAMESPACE && prefix === null && plainElements.has(name) ? idForLater(this) : allocate(this);
    if (id !== 0) recordElement(this, id, name, namespace);
    const element = createElementObject(name, namespace, id, this, prefix, override);
    if (name === "template" && implementsNode(element, TemplateElement)) {
      const contents = new DocumentFragment(this, undefined, id);
      templateContents.set(element, contents);
      nodeState(contents).templateContent = true;
    }
    return element;
  }

  [buildChildren](parent: Node): Node[] {
    const state = nodeState(parent);
    const journal = journalFor(parent)!;
    const { slots } = journal.nodes!;
    const asleep = slots[state.id & MAX_SLOT];
    const list = engineOf(journal.nodes!).parsedChildren!(state.id);
    state.children = new FragmentReader(this, journal, list, asleep === parent ? undefined : asleep as DormantTree).nodes(parent);
    return state.children;
  }

  createTextNode(data: string): Text {
    if (arguments.length === 0) throw new TypeError("createTextNode requires data");
    return new Text(String(data), this);
  }

  createAttribute(localName: string): Attr {
    if (arguments.length === 0) throw new TypeError("createAttribute requires a name");
    const { html } = documents.get(this)!;
    const name = validateLocalName(html ? lowerAscii(String(localName)) : String(localName), false);
    return createAttr(this, new Attribute(plainName(name), ""));
  }

  createAttributeNS(namespace: string | null, qualified: string): Attr {
    if (arguments.length < 2) throw new TypeError("createAttributeNS requires a namespace and a name");
    namespace = namespace == null || namespace === "" ? null : String(namespace);
    const name = String(qualified);
    const { prefix, localName } = qualifiedName(namespace, name);
    return createAttr(this, new Attribute(attributeName(name, localName, prefix, namespace), ""));
  }

  createComment(data: string): Comment {
    if (arguments.length === 0) throw new TypeError("createComment requires data");
    return new Comment(String(data), this);
  }

  createDocumentFragment(): DocumentFragment { return new DocumentFragment(this); }
  createRange(): Range { return createRange(this); }
  createTreeWalker(root: Node, whatToShow = NodeFilter.SHOW_ALL, filter: Parameters<typeof treeWalker>[2] = null): TreeWalker {
    return treeWalker(root, whatToShow, filter);
  }
  createNodeIterator(root: Node, whatToShow = NodeFilter.SHOW_ALL, filter: Parameters<typeof nodeIterator>[2] = null): NodeIterator {
    if (arguments.length === 0) throw new TypeError("createNodeIterator requires a root");
    return nodeIterator(root, whatToShow, filter);
  }
  get implementation(): DOMImplementation {
    let implementation = implementations.get(this);
    if (implementation === undefined) implementations.set(this, implementation = new DOMImplementation(implementationToken, this));
    return implementation;
  }
  createEvent(interfaceName: string): Event { return createLegacyEvent(interfaceName); }
  getElementById(id: string): Element | null { return byId(this, String(id)); }
  getElementsByTagName(name: string): HTMLCollection<Element> { return byTag(this, String(name)); }
  getElementsByTagNameNS(namespace: string | null, name: string): HTMLCollection<Element> { return byTagNS(this, namespace, String(name)); }
  getElementsByClassName(names: string): HTMLCollection<Element> { return byClass(this, String(names)); }

  importNode<T extends Node>(node: T, deep = false): T {
    expectNode(node);
    if (implementsNode(node, Document)) fail("NotSupportedError", "Cannot import a Document");
    if (implementsNode(node, ShadowRoot)) fail("NotSupportedError", "Cannot import a shadow root");
    return cloneNodeInto(node, this, Boolean(deep)) as T;
  }

  adoptNode<T extends Node>(node: T): T {
    expectNode(node);
    if (implementsNode(node, Document)) fail("NotSupportedError", "Cannot adopt a Document");
    if (implementsNode(node, ShadowRoot)) fail("HierarchyRequestError", "Cannot adopt a shadow root");
    if (implementsNode(node, Attr)) {
      node.ownerElement?.removeAttributeNode(node);
      nodeState(node).owner = this;
      return node;
    }
    blurRemoved([node]);
    if (node.parentNode !== null) unlink(node.parentNode, node);
    adoptSubtree(this, node);
    return node;
  }

  // Of the editing commands, Vellium runs those that insert or delete text,
  // selectAll, and copy and cut, which write the platform clipboard as the
  // shortcuts do. Like Chromium, a script may run those two only during a
  // user gesture.
  execCommand(commandId: string, _showUI = false, value = ""): boolean {
    if (arguments.length === 0) throw new TypeError("execCommand requires a command");
    const state = documents.get(this)!;
    // Like Chromium, a listener of one command cannot run another.
    if (state.executing) return false;
    state.executing = true;
    try { return this.#execute(String(commandId), String(value)); }
    finally { state.executing = false; }
  }

  #execute(commandId: string, value: string): boolean {
    if (selectAllCommand(this, commandId)) {
      const focused = focusedElement(this);
      const now = (globalThis as { performance?: { now(): number } }).performance?.now() ?? 0;
      if (focused === null || !textControl(focused)) return selectAllContents(this, focused, now);
      menuEdit(this, "selectAll", now, focused);
      return true;
    }
    const edit = textCommand(commandId);
    if (edit !== null) {
      const focused = focusedElement(this, false);
      const now = (globalThis as { performance?: { now(): number } }).performance?.now() ?? 0;
      if (!textControl(focused)) return focused !== null && runTextCommand(focused, edit, value, now);
      if (!editable(focused)) return false;
      byScript(() => editControl(focused, edit.key, now, edit.key === "" ? value : null, true));
      return true;
    }
    const command = clipboardCommand(this, commandId);
    if (command === null || !hasTransientActivation(this)) return false;
    const target = focusedElement(this) ?? this.body ?? this.documentElement;
    if (target === null) return false;
    const clock = globalThis as { performance?: { now(): number } };
    command(target, clock.performance?.now() ?? 0);
    return true;
  }

  queryCommandSupported(commandId: string): boolean {
    if (arguments.length === 0) throw new TypeError("queryCommandSupported requires a command");
    return selectAllCommand(this, commandId) || textCommand(commandId) !== null || clipboardCommand(this, commandId) !== null;
  }

  queryCommandEnabled(commandId: string): boolean {
    if (arguments.length === 0) throw new TypeError("queryCommandEnabled requires a command");
    if (selectAllCommand(this, commandId)) {
      const focused = focusedElement(this);
      return focused !== null && textControl(focused) || selectAllRange(this, focused) !== null;
    }
    if (textCommand(commandId) !== null) {
      const focused = focusedElement(this, false);
      return textControl(focused) ? editable(focused) : focused !== null && selectedRange(focused) !== null;
    }
    if (clipboardCommand(this, commandId) === null || !hasTransientActivation(this)) return false;
    const target = focusedElement(this);
    if (target !== null && clipboardControl(this, target)) return clipboardSelection(this, target) !== "";
    const clip = documentClip(this);
    return clip !== null && !clip.range.collapsed && (lowerAscii(String(commandId)) === "copy" || clip.host !== null);
  }
}

export class XMLDocument extends Document {}

const SUPPORTED_PARSER_TYPES = new Set([
  "text/html",
  "text/xml",
  "application/xml",
  "application/xhtml+xml",
  "image/svg+xml",
]);

export class DOMParser {
  parseFromString(string: string, type: string): Document {
    if (arguments.length < 2) {
      throw new TypeError("DOMParser.parseFromString requires 2 arguments");
    }
    const text = String(string);
    const mime = String(type);
    if (!SUPPORTED_PARSER_TYPES.has(mime)) {
      throw new TypeError(
        `Failed to execute 'parseFromString' on 'DOMParser': The provided value '${mime}' is not a valid enum value of type SupportedType.`,
      );
    }
    const bindings = realmDocument !== undefined ? documents.find(realmDocument)?.bindings : undefined;
    const url = realmDocument !== undefined ? documents.get(realmDocument)!.url : "about:blank";
    if (mime === "text/html") {
      if (bindings?.parseHtml === undefined) {
        fail("NotSupportedError", "HTML document parsing requires the document engine");
      }
      const parsed = bindings.parseHtml(text);
      const doc = new Document(null, 0, parsed.quirksMode, null, true, mime);
      documents.get(doc)!.url = url;
      materializeDocument(doc, parsed.nodes, true);
      return doc;
    }
    if (bindings?.parseXml === undefined) {
      fail("NotSupportedError", "XML document parsing requires the document engine");
    }
    const result = bindings.parseXml(text);
    const doc = new XMLDocument(null, 0, 0, null, false, mime);
    documents.get(doc)!.url = url;
    if (Array.isArray(result)) {
      materializeDocument(doc, result, false);
      return doc;
    }
    buildParserErrorDocument(doc, result.error, result.line, result.column);
    return doc;
  }
}

const implementationToken = Symbol("DOMImplementation constructor");
const implementations = new WeakMap<Document, DOMImplementation>();

function documentType(owner: Document, name: string, publicId: string, systemId: string): DocumentType {
  const id = allocate(owner);
  journalFor(owner)?.record(Opcode.CreateNode, id, NodeType.DocumentType, name);
  return new DocumentType(id, owner, name, publicId, systemId);
}

/** Creates documents without a browsing context, as DOMParser's are: inert and outside the journal. */
export class DOMImplementation {
  readonly #document: Document;

  constructor(token: symbol, document: Document) {
    if (token !== implementationToken) throw new TypeError("Illegal constructor");
    this.#document = document;
  }

  createDocumentType(name: string, publicId: string, systemId: string): DocumentType {
    if (arguments.length < 3) throw new TypeError("createDocumentType requires a name, a public ID and a system ID");
    name = String(name);
    if (/[\0\t\n\f\r >]/.test(name)) fail("InvalidCharacterError", "Invalid doctype name");
    return documentType(this.#document, name, String(publicId), String(systemId));
  }

  createDocument(namespace: string | null, qualified: string | null, doctype: DocumentType | null = null): XMLDocument {
    if (arguments.length < 2) throw new TypeError("createDocument requires a namespace and a qualified name");
    namespace = namespace == null || namespace === "" ? null : String(namespace);
    const name = qualified === null ? "" : String(qualified);
    if (doctype !== null && !implementsNode(doctype, DocumentType)) throw new TypeError("Expected a DocumentType");
    const contentType = namespace === HTML_NAMESPACE ? "application/xhtml+xml" :
      namespace === SVG_NAMESPACE ? "image/svg+xml" : "application/xml";
    const document = new XMLDocument(null, 0, 0, null, false, contentType);
    const element = name === "" ? null : document.createElementNS(namespace, name);
    if (doctype !== null) document.appendChild(doctype);
    if (element !== null) document.appendChild(element);
    return document;
  }

  createHTMLDocument(title?: string): Document {
    const document = new Document(null, 0, 0, null, true, "text/html");
    document.appendChild(documentType(document, "html", "", ""));
    const root = document.appendChild(document.createElement("html"));
    const head = root.appendChild(document.createElement("head"));
    if (title !== undefined) head.appendChild(document.createElement("title")).appendChild(document.createTextNode(String(title)));
    root.appendChild(document.createElement("body"));
    return document;
  }

  hasFeature(): boolean { return true; }
}
Object.defineProperty(DOMImplementation.prototype, Symbol.toStringTag, { value: "DOMImplementation", configurable: true });

const voidElements = new Set("area base br col embed hr img input link meta param source track wbr".split(" "));
const rawText = new Set("iframe noembed noframes plaintext script style xmp".split(" "));
function htmlEscape(value: string, attribute: boolean): string {
  if (!/[&\u00a0<>"]/.test(value)) return value;
  value = value.replaceAll("&", "&amp;").replaceAll("\u00a0", "&nbsp;").replaceAll("<", "&lt;").replaceAll(">", "&gt;");
  return attribute ? value.replaceAll('"', "&quot;") : value;
}

function htmlChildren(node: Node): string {
  const parent = implementsNode(node, TemplateElement) ? node.content ?? node : node;
  let html = "";
  for (const child of childrenOf(parent)) html += serializeHTML(child);
  return html;
}

function htmlStartTag(node: Element): string {
  const { localName, prefix } = nodeState(node).name!;
  let html = "<" + (prefix === null ? localName : prefix + ":" + localName);
  for (const attribute of attributeRecords(node)) {
    html += " " + attribute.name + '="' + htmlEscape(attribute.value, true) + '"';
  }
  return html + ">";
}

function serializeHTML(node: Node): string {
  const { type, name, parent, value } = nodeState(node);
  if (type === ELEMENT) {
    const { localName, namespaceURI, prefix } = name!;
    const html = htmlStartTag(node as Element);
    return namespaceURI === HTML_NAMESPACE && voidElements.has(localName) ?
      html : html + htmlChildren(node) + "</" + (prefix === null ? localName : prefix + ":" + localName) + ">";
  }
  if (implementsNode(node, Text)) {
    const within = parent === null ? undefined : nodeState(parent).name;
    return within?.namespaceURI === HTML_NAMESPACE && rawText.has(within.localName) ? value! : htmlEscape(value!, false);
  }
  if (implementsNode(node, Comment)) return "<!--" + node.data + "-->";
  if (implementsNode(node, DocumentType)) return "<!DOCTYPE " + node.name + ">";
  return "";
}

export class XMLSerializer {
  serializeToString(root: Node): string {
    if (!implementsNode(root, Node)) throw new TypeError("XMLSerializer.serializeToString requires a Node");
    return serializeXML(root);
  }
  get [Symbol.toStringTag](): string { return "XMLSerializer"; }
}

for (const name of [...globalEventHandlers, "visibilitychange", "slotchange"]) {
  reflectedEvent(Document.prototype, name);
}
for (const name of globalEventHandlers) {
  reflectedEvent(SVGElement.prototype, name);
  // Window keeps its own onerror, which takes the error's five arguments.
  if (name !== "error") reflectedEvent(Window.prototype, name);
}
reflectedEvent(ShadowRoot.prototype, "slotchange");
reflectedEvent(Window.prototype, "unhandledrejection");
reflectedEvent(Window.prototype, "rejectionhandled");

// Constructed stylesheets and the adoptedStyleSheets of documents and shadow roots.

type ConstructedState = {
  id: number;
  document: Document;
  count: number;
  raw: boolean;
  rules?: readonly string[];
  adopters: Set<Document | ShadowRoot>;
};
const constructedStates = new WeakMap<CSSStyleSheet, ConstructedState>();
const releasedSheets = new FinalizationRegistry<{ journal: Journal; id: number }>(({ journal, id }) => journal.release(id));

installConstructedSheets((sheet, media) => {
  const document = realmDocument ?? defaultDocument();
  const journal = journalFor(document);
  const id = allocate(document);
  if (journal !== null && id !== 0) {
    journal.record(Opcode.CreateSheet, id, media === "" ? NO_STRING : media, 0);
    releasedSheets.register(sheet, { journal, id });
  }
  const state: ConstructedState = { id, document, count: 0, raw: false, adopters: new Set() };
  constructedStates.set(sheet, state);
  const insert = (index: number, rule: string) => {
    if (id !== 0) journal?.record(Opcode.SheetInsert, id, index, rule);
    state.count++;
  };
  const remove = (index: number) => {
    if (id !== 0) journal?.record(Opcode.SheetDelete, id, index, 0);
    state.count--;
  };
  const engine = () => {
    const host = documents.get(document)!.cssom;
    if (host === undefined) fail("NotSupportedError", "Stylesheet rules require the document engine");
    return host;
  };
  const constructed: Constructed = {
    replacing: false,
    replace(text) {
      while (state.count !== 0) remove(state.count - 1);
      state.raw = text !== "";
      state.rules = state.raw ? undefined : [];
      if (state.raw) insert(0, text);
    },
    disabledChanged() {
      for (const scope of state.adopters) adoptedOf(scope).sync();
    },
    queue: task => queueDocumentTask(document, task),
  };
  return {
    constructed,
    source: {
      read() {
        if (!state.raw) return state.rules ?? [];
        const host = engine();
        flushDocument(document);
        const serialized = host.query(10, id) as string[];
        while (state.count !== 0) remove(state.count - 1);
        for (const [index, rule] of serialized.entries()) insert(index, rule);
        state.raw = false;
        return state.rules = serialized;
      },
      parse: rule => /^\s*@import\b/i.test(rule) ? null : engine().cssParseRule(rule),
      insert,
      remove,
    },
  };
});

type AdoptedSheets = {
  /** The ObservableArray that adoptedStyleSheets returns. */
  readonly array: CSSStyleSheet[];
  replace(value: Iterable<CSSStyleSheet>): void;
  /** Sends the enabled sheets to the engine. */
  sync(): void;
};
const adoptedLists = new WeakMap<Document | ShadowRoot, AdoptedSheets>();

function adoptedOf(scope: Document | ShadowRoot): AdoptedSheets {
  return implementsNode(scope, ShadowRoot) ? shadowState(scope).adopted : documentAdopted(scope);
}

function documentAdopted(document: Document): AdoptedSheets {
  let adopted = adoptedLists.get(document);
  if (adopted === undefined) adoptedLists.set(document, adopted = adoptedSheets(document));
  return adopted;
}

function arrayIndex(key: PropertyKey): number | null {
  if (typeof key !== "string") return null;
  const index = Number(key);
  return Number.isInteger(index) && index >= 0 && index < 0xffff_ffff && String(index) === key ? index : null;
}

function adoptedSheets(scope: Document | ShadowRoot): AdoptedSheets {
  const backing: CSSStyleSheet[] = [];
  let adopters = new Set<CSSStyleSheet>();
  const check = (value: unknown): CSSStyleSheet => {
    if (!(value instanceof CSSStyleSheet)) {
      throw new TypeError("Failed to convert value to 'CSSStyleSheet'.");
    }
    const state = constructedStates.get(value);
    if (state === undefined || !isConstructed(value)) {
      throw new DOMException("Can't adopt non-constructed stylesheets.", "NotAllowedError");
    }
    if (state.document !== ownerOf(scope)) {
      throw new DOMException("Sharing constructed stylesheets in multiple documents is not allowed", "NotAllowedError");
    }
    return value;
  };
  const adopted: AdoptedSheets = {
    array: new Proxy(backing, {
      set(target, key, value, receiver) {
        const index = arrayIndex(key);
        if (index !== null) {
          if (index > target.length) return false;
          target[index] = check(value);
          adopted.sync();
          return true;
        }
        if (key === "length") {
          const length = Number(value);
          if (!Number.isInteger(length) || length < 0 || length > target.length) {
            if (length === target.length) return true;
            throw new RangeError("adoptedStyleSheets can only be shortened by setting length");
          }
          target.length = length;
          adopted.sync();
          return true;
        }
        return Reflect.set(target, key, value, receiver);
      },
      defineProperty(target, key, descriptor) {
        const index = arrayIndex(key);
        if (index === null) return Reflect.defineProperty(target, key, descriptor);
        if (index > target.length || !("value" in descriptor)) return false;
        target[index] = check(descriptor.value);
        adopted.sync();
        return true;
      },
      deleteProperty(target, key) {
        const index = arrayIndex(key);
        if (index === null) return Reflect.deleteProperty(target, key);
        if (index !== target.length - 1) return false;
        target.length = index;
        adopted.sync();
        return true;
      },
    }),
    replace(value) {
      if (value === null || typeof value !== "object" || typeof (value as Iterable<unknown>)[Symbol.iterator] !== "function") {
        throw new TypeError("The provided value cannot be converted to a sequence.");
      }
      const sheets = Array.from(value as Iterable<unknown>, check);
      backing.length = 0;
      backing.push(...sheets);
      adopted.sync();
    },
    sync() {
      const current = new Set(backing);
      for (const sheet of adopters) if (!current.has(sheet)) constructedStates.get(sheet)?.adopters.delete(scope);
      for (const sheet of current) constructedStates.get(sheet)?.adopters.add(scope);
      adopters = current;
      const journal = journalFor(scope);
      if (journal === null) return;
      const id = nodeId(scope);
      journal.record(Opcode.AdoptSheet, id, 0, 0);
      for (const sheet of backing) {
        const state = constructedStates.get(sheet)!;
        if (!sheet.disabled && state.id !== 0) journal.record(Opcode.AdoptSheet, id, state.id, 0);
      }
    },
  };
  return adopted;
}

installShadowTrees({
  isNode: nodes.has,
  root: target => nodes.has(target) ? rootOf(target as Node) : null,
  host: node => nodes.has(node) ? nodeState(node as Node).host ?? null : null,
  closed: root => implementsNode(root, ShadowRoot) && shadowState(root).mode === "closed",
  includes: (ancestor, node) => nodes.has(node) && shadowIncludingContains(ancestor as Node, node as Node),
  assigned: node => nodes.has(node) && Boolean(nodeState(node as Node).assignedSlot),
});

ceReactions(Node.prototype, ["nodeValue", "textContent", "appendChild", "insertBefore", "removeChild", "replaceChild", "normalize", "cloneNode"]);
ceReactions(ParentNode.prototype, ["append", "prepend", "replaceChildren"]);
mixParentNode();
ceReactions(CharacterData.prototype, ["before", "after", "replaceWith", "remove"]);
ceReactions(DocumentType.prototype, ["remove"]);
ceReactions(Element.prototype, ["before", "after", "replaceWith", "remove", "innerHTML", "insertAdjacentElement", "insertAdjacentText",
  "insertAdjacentHTML", "id", "className", "setAttribute", "setAttributeNS", "removeAttribute", "removeAttributeNS", "toggleAttribute"]);
for (const { prototype } of [HTMLElement, SVGElement]) {
  for (const [name, member] of Object.entries(Object.getOwnPropertyDescriptors(focusMembers))) {
    Object.defineProperty(prototype, name, { ...member, enumerable: true });
  }
}
ceReactions(HTMLElement.prototype, ["innerText", "tabIndex"]);
ceReactions(Document.prototype, ["createElement", "createElementNS", "importNode", "adoptNode", "title"]);
ceReactions(CSSStyleDeclaration.prototype, ["cssText", "setProperty", "removeProperty"]);
ceReactions(Element.prototype, ["setAttributeNode", "setAttributeNodeNS", "removeAttributeNode"]);
ceReactions(Attr.prototype, ["value", "nodeValue"]);
ceReactions(NamedNodeMap.prototype, ["setNamedItem", "setNamedItemNS", "removeNamedItem", "removeNamedItemNS"]);
ceReactions(Range.prototype, ["deleteContents", "extractContents", "cloneContents", "insertNode", "surroundContents", "createContextualFragment"]);

function attributeKey(namespace: string | null, localName: string): string {
  return namespace ? `${namespace}\0${localName}` : plainName(localName).key;
}

function attributeAtomFor(journal: Journal, { of }: Attribute): number {
  if (of.journal !== journal.serial) {
    of.atom = of.namespaceURI === null ? journal.intern(AtomKind.Attribute, of.name) :
      journal.intern(AtomKind.QualifiedAttribute, attributeKey(of.namespaceURI, of.name));
    of.journal = journal.serial;
  }
  return of.atom;
}

const STYLE = plainName("style");
const STYLE_KEY = STYLE.key;

// Chromium keeps a style attribute that the CSSOM created out of the element's
// attribute list until something reads the attribute or the whole list, so
// an attribute added in between comes first: KaTeX sets a symbol's margin
// before its class and Chromium serializes `class` before `style`. Such an
// attribute is `unsyncedStyle` and stays last until this.
function syncStyle(element: Element): void {
  const { views } = nodeState(element);
  if (views?.unsyncedStyle) views.unsyncedStyle = false;
}

/** The element's attributes, with the style attribute read when `key` names it. */
function attributesFor(element: Element, key: string): AttributeList<Attribute> | undefined {
  if (key === STYLE_KEY) syncStyle(element);
  return nodeState(element).attributes;
}

function storeAttribute(element: Element, attribute: Attribute): void {
  const { key } = attribute.of;
  matchVersion++;
  if (namesElement(attribute)) elementNames.add(attribute.value);
  const attributes = nodeState(element).attributes ??= new AttributeList();
  const style = key !== STYLE_KEY ? attributes.get(STYLE_KEY) : undefined;
  const moves = style !== undefined && nodeState(element).views?.unsyncedStyle && attributes.get(key) === undefined;
  attributes.set(key, attribute);
  if (moves) {
    attributes.delete(STYLE_KEY);
    attributes.set(STYLE_KEY, style);
  }
}

function namesElement(attribute: Attribute): boolean {
  return attribute.namespaceURI === null && (attribute.localName === "id" || attribute.localName === "name");
}

function invalidateWindowName(element: Element, attribute: Attribute): void {
  if (namesElement(attribute)) documents.get(element.ownerDocument)!.windowElements = undefined;
}

function writeAttribute(element: Element, attribute: Attribute, initial = false): void {
  const { key } = attribute.of;
  const oldValue = initial ? null : attributesFor(element, key)?.get(key)?.value ?? null;
  storeAttribute(element, attribute);
  invalidateWindowName(element, attribute);
  const journal = journalOf(element);
  if (journal !== null) {
    journal.record(Opcode.SetAttr, nodeId(element), attributeAtomFor(journal, attribute), attribute.value);
  }
  if (!initial) {
    queueMutation(element, { type: "attributes", name: attribute.localName, namespace: attribute.namespaceURI, oldValue });
    customElementAttributeChanged(element, attribute.localName, oldValue, attribute.value, attribute.namespaceURI);
    if (attribute.namespaceURI === null) slotAttributeChanged(element, attribute.localName, oldValue, attribute.value);
  }
  if (attribute.namespaceURI === null && element.namespaceURI === HTML_NAMESPACE) (element as HTMLElement)[attributeChanged](attribute.name, oldValue);
}

function eraseAttribute(element: Element, attribute: Attribute): void {
  const { key } = attribute.of;
  detachAttr(element, key, attribute);
  nodeState(element).attributes!.delete(key);
  matchVersion++;
  invalidateWindowName(element, attribute);
  const journal = journalOf(element);
  if (journal !== null) {
    journal.record(Opcode.RemoveAttr, nodeId(element), attributeAtomFor(journal, attribute), 0);
  }
  queueMutation(element, { type: "attributes", name: attribute.localName, namespace: attribute.namespaceURI, oldValue: attribute.value });
  customElementAttributeChanged(element, attribute.localName, attribute.value, null, attribute.namespaceURI);
  if (attribute.namespaceURI === null) slotAttributeChanged(element, attribute.localName, attribute.value, null);
  if (attribute.namespaceURI === null && element.namespaceURI === HTML_NAMESPACE) (element as HTMLElement)[attributeChanged](attribute.name, attribute.value);
}

function unlink(parent: Node, child: Node, suppressObserver = false, syncText = true): void {
  const journal = journalOf(parent);
  const previous = suppressObserver ? null : child.previousSibling;
  const next = suppressObserver ? null : child.nextSibling;
  observeDetachedSubtree(child, parent);
  nodeIteratorsBeforeRemove(child);
  detach(parent, child);
  journal?.record(Opcode.Remove, nodeId(parent), nodeId(child), 0);
  if (!suppressObserver) queueMutation(parent, { type: "childList", added: [], removed: [child], previous, next });
  treeChanged(parent, child, false);
  if (syncText && implementsNode(parent, HTMLStyleElement) && implementsNode(child, Text)) syncStyleText(parent, true);
}

function cloneNodeInto(source: Node, targetDoc: Document, deep: boolean, upgrade = true): Node {
  let clone: Node;
  const { type } = nodeState(source);
  if (type === TEXT) return targetDoc.createTextNode(nodeState(source).value!);
  if (type === ATTRIBUTE && implementsNode(source, Attr)) {
    const { name, localName, prefix, namespaceURI, value } = source;
    return createAttr(targetDoc, new Attribute(attributeName(name, localName, prefix, namespaceURI), value));
  }
  if (type === ELEMENT && implementsNode(source, Element)) {
    clone = targetDoc[createElementInternal](source.localName, source.namespaceURI, source.prefix);
    const definition = upgrade ? lookupDefinition(targetDoc, source.namespaceURI, source.localName) : null;
    if (definition !== null) enqueueUpgrade(clone as Element, definition);
    for (const attribute of attributeRecords(source)) writeAttribute(clone as Element, attribute, true);
    if (source.localName === "input" && implementsNode(source, HTMLInputElement) && implementsNode(clone, HTMLInputElement)) source[cloneInput](clone);
    const shadow = nodeState(source).shadow;
    if (shadow !== undefined && shadowState(shadow).clonable) {
      const { mode, delegatesFocus, slotAssignment, serializable, declarative } = shadowState(shadow);
      const root = attachShadowRoot(clone as Element, { mode, delegatesFocus, slotAssignment, clonable: true, serializable });
      shadowState(root).declarative = declarative;
      for (const child of childrenOf(shadow)) root.appendChild(cloneNodeInto(child, targetDoc, true, upgrade));
    }
  } else if (implementsNode(source, Comment)) clone = targetDoc.createComment(source.data);
  else if (implementsNode(source, DocumentType)) {
    const id = allocate(targetDoc);
    journalFor(targetDoc)?.record(Opcode.CreateNode, id, NodeType.DocumentType, source.name);
    clone = new DocumentType(id, targetDoc, source.name, source.publicId, source.systemId);
  } else if (implementsNode(source, Document)) {
    const { journal, quirks, allocator, html, contentType } = documents.get(source)!;
    clone = implementsNode(source, XMLDocument)
      ? new XMLDocument(journal, 0, quirks, allocator, html, contentType)
      : new Document(journal, 0, quirks, allocator, html, contentType);
  } else clone = targetDoc.createDocumentFragment();
  if (deep) {
    cloneChildren(source, clone, targetDoc, upgrade);
    if (type === ELEMENT && implementsNode(source, TemplateElement) && implementsNode(clone, TemplateElement) && source.content && clone.content) {
      cloneChildren(source.content, clone.content, targetDoc, false);
    }
  }
  return clone;
}

function cloneChildren(source: Node, clone: Node, targetDoc: Document, upgrade: boolean): void {
  const state = nodeState(clone);
  const { type } = state;
  for (const child of childrenOf(source)) {
    const item = cloneNodeInto(child, targetDoc, true, upgrade);
    // A new node in a new one needs nothing but the link, unless `treeChanged` has something to do.
    if (type === NodeType.Document || state.reacts || nodeState(item).reacts || made.selects || feedsSlots(state) ||
        customElementsActive.enabled) {
      clone.appendChild(item);
      continue;
    }
    sendWith(clone, item);
    const id = linkFreshChild(clone, state, item);
    journalOf(clone)?.record(Opcode.Insert, state.id, id, 0);
    if (state.editable) updateEditability(item, true);
  }
}

/** Records a text or one of the `plainElements` for `recordSubtree`, without the looks for what those never have. */
function recordPlain(journal: Journal, id: number, { type, name, value, attributes, editable, shadow }: NodeState): boolean {
  if (type === TEXT) {
    journal.record(Opcode.CreateText, id, value!, 0);
    return true;
  }
  if (name?.namespaceURI !== HTML_NAMESPACE || name.prefix !== null || shadow !== undefined || !plainElements.has(name.localName)) return false;
  journal.record(Opcode.CreateElement, id, journal.intern(AtomKind.Tag, name.localName), journal.intern(AtomKind.Namespace, HTML_NAMESPACE));
  for (const attribute of attributes?.values() ?? []) {
    journal.record(Opcode.SetAttr, id, attributeAtomFor(journal, attribute), attribute.value);
  }
  if (editable) journal.record(Opcode.SetState, id, ElementState.Editable, ElementState.Editable);
  return true;
}

function recordSubtree(journal: Journal, allocateId: () => number, node: Node,
                       onNode?: (node: Node, id: number) => void): number {
  const id = allocateId();
  onNode?.(node, id);
  const state = nodeState(node);
  if (recordPlain(journal, id, state)) {
    // Its children follow.
  } else if (implementsNode(node, Element)) {
    const tag = journal.intern(AtomKind.Tag, node.localName);
    const ns = node.namespaceURI === null ? 0 : journal.intern(AtomKind.Namespace, node.namespaceURI);
    journal.record(Opcode.CreateElement, id, tag, ns);
    for (const attribute of state.attributes?.values() ?? []) {
      journal.record(Opcode.SetAttr, id, attributeAtomFor(journal, attribute), attribute.value);
    }
    if (state.editable) journal.record(Opcode.SetState, id, ElementState.Editable, ElementState.Editable);
    if (implementsNode(node, HTMLInputElement) || implementsNode(node, HTMLTextAreaElement) || implementsNode(node, HTMLSelectElement)) {
      const value = node.value;
      if (value !== "") journal.record(Opcode.SetValue, id, value, 0);
    }
    if (implementsNode(node, HTMLInputElement)) {
      if (node.checked) journal.record(Opcode.SetState, id, ElementState.Checked, ElementState.Checked);
      if (node.indeterminate) journal.record(Opcode.SetState, id, ElementState.Indeterminate, ElementState.Indeterminate);
    }
    if (implementsNode(node, HTMLOptionElement) && node.selected) {
      journal.record(Opcode.SetState, id, ElementState.Selected, ElementState.Selected);
    }
    if (implementsNode(node, HTMLElement)) {
      if (node.hasAttribute("disabled") && (implementsNode(node, HTMLInputElement) || implementsNode(node, HTMLTextAreaElement) ||
          implementsNode(node, HTMLSelectElement) || implementsNode(node, HTMLOptionElement) || implementsNode(node, HTMLButtonElement) ||
          node.localName === "fieldset" || node.localName === "optgroup")) {
        journal.record(Opcode.SetState, id, ElementState.Disabled, ElementState.Disabled);
      }
      if (node.hasAttribute("readonly") && (implementsNode(node, HTMLInputElement) || implementsNode(node, HTMLTextAreaElement))) {
        journal.record(Opcode.SetState, id, ElementState.ReadOnly, ElementState.ReadOnly);
      }
    }
    if (implementsNode(node, TemplateElement) && node.content !== undefined) {
      const contentId = allocateId();
      onNode?.(node.content, contentId);
      journal.record(Opcode.CreateNode, contentId, NodeType.DocumentFragment, id);
      for (const child of childrenOf(node.content)) {
        const childId = recordSubtree(journal, allocateId, child, onNode);
        journal.record(Opcode.Insert, contentId, childId, 0);
      }
    }
    if (state.shadow !== undefined) {
      const rootId = allocateId();
      onNode?.(state.shadow, rootId);
      journal.record(Opcode.AttachShadow, rootId, id, 0);
      for (const child of childrenOf(state.shadow)) {
        const childId = recordSubtree(journal, allocateId, child, onNode);
        journal.record(Opcode.Insert, rootId, childId, 0);
      }
    }
  } else if (implementsNode(node, Text)) {
    journal.record(Opcode.CreateText, id, node.data, 0);
  } else if (implementsNode(node, Comment)) {
    journal.record(Opcode.CreateNode, id, NodeType.Comment, node.data);
  } else if (implementsNode(node, DocumentType)) {
    journal.record(Opcode.CreateNode, id, NodeType.DocumentType, node.name);
  } else if (implementsNode(node, DocumentFragment)) {
    journal.record(Opcode.CreateNode, id, NodeType.DocumentFragment, NO_STRING);
  }
  for (const child of childrenOf(node)) {
    const childId = recordSubtree(journal, allocateId, child, onNode);
    journal.record(Opcode.Insert, id, childId, 0);
  }
  return id;
}

function setOwnerSubtree(targetDoc: Document, root: Node): void {
  const pending: Node[] = [root];
  while (pending.length !== 0) {
    const current = pending.pop()!;
    const state = nodeState(current);
    state.owner = targetDoc;
    for (const child of childrenOf(current)) pending.push(child);
    if (implementsNode(current, TemplateElement) && current.content !== undefined) pending.push(current.content);
    if (state.shadow !== undefined) pending.push(state.shadow);
  }
}

function demoteSubtree(sourceJournal: Journal, targetDoc: Document, root: Node): void {
  const tracker = sourceJournal.nodes;
  const detachAndRelease = (node: Node) => {
    const state = nodeState(node);
    if (tracker !== undefined) wake(tracker, state, node);
    const id = state.id;
    for (const child of [...childrenOf(node)]) {
      const childId = nodeState(child).id;
      if (id !== 0 && childId !== 0) sourceJournal.record(Opcode.Remove, id, childId, 0);
      detachAndRelease(child);
    }
    if (implementsNode(node, TemplateElement) && node.content !== undefined) {
      detachAndRelease(node.content);
    }
    if (state.shadow !== undefined) detachAndRelease(state.shadow);
    if (id !== 0 && !implementsNode(node, Document)) {
      if (tracker !== undefined) tracker.slots[id & MAX_SLOT] = undefined;
      state.noted = false;
      sourceJournal.release(id);
      state.id = 0;
    }
    state.owner = targetDoc;
  };
  detachAndRelease(root);
}

function adoptSubtree(targetDoc: Document, root: Node): void {
  const oldDocument = ownerOf(root);
  if (oldDocument === targetDoc) return;
  const sourceJournal = journalFor(root);
  const targetJournal = journalFor(targetDoc);
  if (sourceJournal !== null && sourceJournal !== targetJournal) {
    demoteSubtree(sourceJournal, targetDoc, root);
  }
  if (targetJournal !== null && sourceJournal !== targetJournal) {
    recordSubtree(targetJournal, () => allocate(targetDoc), root, (node, id) => {
      const state = nodeState(node);
      state.owner = targetDoc;
      state.id = id;
      rememberNode(targetJournal, state, node);
    });
    // Slots list their assigned nodes once every node has an id.
    for (const node of shadowIncludingDescendants(root)) {
      if (!implementsNode(node, HTMLSlotElement)) continue;
      const assigned = slotStates.get(node)?.assigned ?? [];
      if (assigned.length === 0) continue;
      targetJournal.record(Opcode.AssignSlot, nodeId(node), 0, 0);
      for (const slotted of assigned) targetJournal.record(Opcode.AssignSlot, nodeId(node), nodeId(slotted), 0);
    }
  } else if (sourceJournal === targetJournal) {
    // Detached builds carry the quirks mode of the owner.
    matchVersion++;
    setOwnerSubtree(targetDoc, root);
  }
  for (const node of [root, ...shadowIncludingDescendants(root)]) {
    // Adopted stylesheets belong to their document, so a moved shadow root drops them.
    if (implementsNode(node, ShadowRoot)) shadowState(node).adopted.replace([]);
    if (customElementsActive.enabled) customElementAdopted(node, oldDocument, targetDoc);
  }
}

/** The state of a node that is an element or text in no tree and can go into
 * an element or fragment of the same document. */
function newChildState(parent: Node, child: Node): NodeState | undefined {
  const state = nodes.find(child);
  const parentState = nodeState(parent);
  if (state === undefined || state.type !== ELEMENT && state.type !== TEXT || state.parent !== null ||
      parentState.type !== ELEMENT && (parentState.type !== NodeType.DocumentFragment || parentState.host !== undefined) ||
      state.owner !== parentState.owner || parentState.reacts && implementsNode(parent, HTMLStyleElement)) return undefined;
  const holds = state.children !== undefined || state.shadow !== undefined ? shadowIncludingContains(child, parent) : child === parent;
  return holds ? undefined : state;
}

/**
 * Puts a node as `insertNew` takes it in the place of a child, without moving
 * the children after it twice. Returns whether it did. `mutate` replaces a
 * child whose removal can run script or change what a control or slot holds.
 */
function replaceWithNew(parent: Node, child: Node, old: Node): boolean {
  const state = newChildState(parent, child);
  const oldState = nodeState(old);
  if (state === undefined || oldState.reacts || made.selects || feedsSlots(nodeState(parent)) ||
      customElementsActive.enabled) return false;
  const document = ownerOf(parent);
  const { active } = documents.get(document)!;
  if (active !== null && shadowIncludingContains(old, active) || selectionAtControl(document)) return false;
  const parentState = nodeState(parent);
  const siblings = childList(parent, parentState)!;
  const index = childIndex(old);
  const previous = siblings[index - 1] ?? null;
  const after = siblings[index + 1] ?? null;
  sendWith(parent, child);
  const journal = journalOf(parent);
  const tracker = journal?.nodes;
  if (tracker !== undefined) {
    wake(tracker, parentState, parent);
    wake(tracker, state, child);
  }
  observeDetachedSubtree(old, parent);
  nodeIteratorsBeforeRemove(old);
  rangesBeforeRemove(old, parent, index);
  matchVersion++;
  siblings[index] = child;
  childListChanged(parentState, state);
  oldState.parent = null;
  if (tracker !== undefined) noteRoot(tracker, oldState, old);
  journal?.record(Opcode.Remove, nodeId(parent), nodeId(old), 0);
  treeChanged(parent, old, false);
  if (after !== null) rangesAfterInsert(parent, index);
  state.place = index;
  state.parent = parent;
  if (state.reacts) noteReacting(parent);
  journal?.record(Opcode.Insert, nodeId(parent), nodeId(child), after === null ? 0 : nodeId(after));
  treeChanged(parent, child, true);
  if (observing.started) {
    queueMutation(parent, { type: "childList", added: [child], removed: [old], previous, next: after });
  }
  startInserted();
  return true;
}

/**
 * Inserts an element or text that is in no tree into an element or fragment of the same
 * document, as a framework does for each node it makes. Returns whether it
 * did: `mutate` handles, and rejects, everything else.
 */
function insertNew(parent: Node, child: Node, before: Node | null): boolean {
  const state = newChildState(parent, child);
  if (state === undefined) return false;
  const parentState = nodeState(parent);
  if (before !== null && nodes.find(before)?.parent !== parent) return false;
  const siblings = childrenOf(parent);
  const index = before === null ? siblings.length : childIndex(before);
  sendWith(parent, child);
  const journal = journalOf(parent);
  const tracker = journal?.nodes;
  if (tracker !== undefined) {
    wake(tracker, parentState, parent);
    wake(tracker, state, child);
  }
  const previous = siblings[index - 1] ?? null;
  if (before === null) addLast(parentState, child);
  else {
    rangesAfterInsert(parent, index);
    parentState.children!.splice(index, 0, child);
    nodeState(before).place = index + 1;
  }
  matchVersion++;
  childListChanged(parentState, state);
  state.place = index;
  state.parent = parent;
  if (state.reacts) noteReacting(parent);
  journal?.record(Opcode.Insert, nodeId(parent), nodeId(child), before === null ? 0 : nodeId(before));
  treeChanged(parent, child, true);
  if (observing.started) {
    queueMutation(parent, { type: "childList", added: [child], removed: [], previous, next: before });
  }
  startInserted();
  return true;
}

/** Whether what is put into a node can change what a select has selected. */
function inSelect(parent: Node): boolean {
  for (let node: Node | null = parent; node !== null; node = nodeState(node).parent) {
    if (implementsNode(node, HTMLSelectElement)) return true;
  }
  return false;
}

/**
 * Moves the children of a fragment into an element or fragment of the same document at
 * once, as `mutate` does one by one. Returns whether it did. It takes only
 * fragments of plain nodes.
 */
function insertFragment(parent: Node, fragment: Node, before: Node | null): boolean {
  const state = nodes.find(fragment);
  const parentState = nodeState(parent);
  if (state?.type !== NodeType.DocumentFragment || state.host !== undefined || state.reacts ||
      parentState.type !== ELEMENT && (parentState.type !== NodeType.DocumentFragment || parentState.host !== undefined) || parentState.reacts && implementsNode(parent, HTMLStyleElement) ||
      state.owner !== parentState.owner || before !== null && nodes.find(before)?.parent !== parent ||
      made.selects && inSelect(parent) || feedsSlots(parentState) || customElementsActive.enabled || hasNodeIterators() ||
      shadowIncludingContains(fragment, parent)) return false;
  const moved = childList(fragment, state);
  if (!moved?.length) return true;
  if (state.id !== 0) nodeId(parent);
  const journal = journalOf(parent);
  const tracker = journal?.nodes;
  if (tracker !== undefined) {
    wake(tracker, parentState, parent);
    wake(tracker, state, fragment);
  }
  const siblings = childList(parent, parentState) ?? (parentState.children = []);
  const index = before === null ? siblings.length : childIndex(before);
  for (const child of moved) {
    observeDetachedSubtree(child, fragment);
    rangesBeforeRemove(child, fragment, 0);
    if (state.id !== 0) journal?.record(Opcode.Remove, state.id, nodeState(child).id, 0);
  }
  matchVersion++;
  state.children = [];
  childListChanged(state);
  if (observing.started) {
    queueMutation(fragment, { type: "childList", added: [], removed: moved, previous: null, next: null });
    queueMutation(parent, { type: "childList", added: moved, removed: [], previous: siblings[index - 1] ?? null, next: before });
  }
  const after = siblings.splice(index);
  for (const [offset, child] of moved.entries()) {
    const childState = nodeState(child);
    rangesAfterInsert(parent, index + offset);
    sendWith(parent, child);
    childState.place = siblings.push(child) - 1;
    childState.parent = parent;
    childListChanged(parentState, childState);
    journal?.record(Opcode.Insert, nodeId(parent), childState.id, before === null ? 0 : nodeId(before));
  }
  for (const child of after) siblings.push(child);
  for (const child of moved) treeChanged(parent, child, true);
  startInserted();
  return true;
}

/** Replaces and inserts children the general way. Exported for tests, which compare the short ways with it. */
export function mutate(parent: Node, incoming: readonly Node[], before: Node | null, removed: readonly Node[] = [], blurred = false): void {
  if (!implementsNode(parent, ParentNode)) fail("HierarchyRequestError", "This node cannot have children");
  if (before !== null) {
    expectNode(before);
    if (before.parentNode !== parent) fail("NotFoundError", "The reference node is not a child");
  }
  const targetDoc = ownerOf(parent);
  const children = new Set<Node>();
  for (const child of incoming) {
    expectNode(child);
    if (shadowIncludingContains(child, parent) || implementsNode(child, Document) ||
        implementsNode(child, DocumentType) && !implementsNode(parent, Document) || implementsNode(child, Attr)) {
      fail("HierarchyRequestError", "Cannot insert an ancestor or this node kind into its descendant");
    }
    for (const item of implementsNode(child, DocumentFragment) ? child.childNodes : [child]) {
      children.delete(item);
      children.add(item);
    }
  }

  const replacing = new Set([...removed, ...children]);
  let reference = before;
  while (reference !== null && replacing.has(reference)) reference = reference.nextSibling;
  if (implementsNode(parent, Document)) {
    const remaining = [...parent.childNodes].filter((child) => !replacing.has(child));
    remaining.splice(reference === null ? remaining.length : remaining.indexOf(reference), 0, ...children);
    const root = remaining.findIndex((child) => implementsNode(child, Element));
    const doctype = remaining.findIndex((child) => implementsNode(child, DocumentType));
    if (remaining.some((child, index) => implementsNode(child, Text) ||
        implementsNode(child, Element) && index !== root || implementsNode(child, DocumentType) && index !== doctype) ||
        root !== -1 && doctype > root) {
      fail("HierarchyRequestError", "Invalid document children");
    }
  }

  // Listeners can have changed the tree, so what was checked is checked again.
  // One that takes the focus back keeps it until the element is gone.
  if (!blurred && blurRemoved(replacing)) {
    return mutate(parent, incoming, before, removed.filter(child => child.parentNode === parent), true);
  }
  for (const child of removed) unlink(parent, child, true, false);
  for (const fragment of incoming) {
    if (implementsNode(fragment, DocumentFragment) && fragment.hasChildNodes()) {
      const detached = [...fragment.childNodes];
      for (const child of detached) unlink(fragment, child, true);
      queueMutation(fragment, { type: "childList", added: [], removed: detached, previous: null, next: null });
    }
  }
  const added = [...children];
  for (const child of children) {
    if (child.parentNode !== null) unlink(child.parentNode, child, false, child.parentNode !== parent);
    if (ownerOf(child) !== targetDoc) adoptSubtree(targetDoc, child);
    sendWith(parent, child);
    insert(parent, child, reference);
    journalOf(parent)?.record(Opcode.Insert, nodeId(parent), nodeId(child), reference === null ? 0 : nodeId(reference));
    treeChanged(parent, child, true);
  }
  if (implementsNode(parent, HTMLStyleElement) && (added.some(node => implementsNode(node, Text)) || removed.some(node => implementsNode(node, Text)))) {
    syncStyleText(parent, true);
  }
  if (added.length !== 0 || removed.length !== 0) {
    const previous = added.length > 0 ? added[0].previousSibling :
      reference !== null ? reference.previousSibling : parent.lastChild;
    queueMutation(parent, { type: "childList", added, removed: [...removed], previous, next: reference });
  }
  startInserted();
}

function replaceParsedChildren(parent: ParentNode, added: Node[]): void {
  const state = nodeState(parent);
  blurRemoved(childrenOf(parent));
  const removed = childrenOf(parent).slice();
  const journal = journalFor(parent);
  const id = nodeId(parent);
  for (const child of removed) unlink(parent, child, true, false);
  // What it gets now goes to sleep again with it.
  if (journal?.nodes !== undefined) wake(journal.nodes, state, parent);
  // The parser only produces fresh nodes owned by this document.
  for (const child of added) {
    const childId = linkFreshChild(parent, state, child);
    journal?.record(Opcode.Insert, id, childId, 0);
    treeChanged(parent, child, true);
  }
  if (implementsNode(parent, HTMLStyleElement) && (added.some(node => implementsNode(node, Text)) || removed.some(node => implementsNode(node, Text)))) {
    syncStyleText(parent, true);
  }
  if (added.length !== 0 || removed.length !== 0) {
    const previous = added.length > 0 ? added[0].previousSibling : parent.lastChild;
    queueMutation(parent, { type: "childList", added, removed, previous, next: null });
  }
  startInserted();
}

function linkFreshChild(parent: Node, parentState: NodeState, child: Node): number {
  const state = nodeState(child);
  matchVersion++;
  state.place = addLast(parentState, child);
  childListChanged(parentState, state);
  state.parent = parent;
  if (state.reacts) noteReacting(parent);
  return state.id;
}

function detach(parent: Node, child: Node): void {
  const state = nodeState(child);
  if (state.parent !== parent) {
    throw new Error("Cannot remove a node from a different parent");
  }
  const parentState = nodeState(parent);
  const siblings = childList(parent, parentState)!;
  const index = childIndex(child);
  rangesBeforeRemove(child, parent, index);
  const tracker = journalFor(parent)?.nodes;
  if (tracker !== undefined) wake(tracker, state, child);
  matchVersion++;
  // Emptying a list goes from its start, where a splice would move all that is left.
  if (index === 0) siblings.shift();
  else siblings.splice(index, 1);
  childListChanged(parentState);
  state.parent = null;
  if (tracker !== undefined) noteRoot(tracker, state, child);
}

function insert(parent: Node, child: Node, before: Node | null): void {
  if (parent.nodeType !== ELEMENT && parent.nodeType !== NodeType.Document &&
      parent.nodeType !== NodeType.DocumentFragment) {
    throw new Error("Cannot insert into a node with no children");
  }
  if (child.nodeType === NodeType.Document || nodeState(child).templateContent ||
      (before !== null && before.parentNode !== parent)) {
    throw new Error("Invalid journal insertion");
  }
  for (let ancestor: Node | null = parent; ancestor !== null; ancestor = ancestor.parentNode) {
    if (ancestor === child) {
      throw new Error("Cannot append an ancestor to its descendant");
    }
  }
  if (before === child) {
    return;
  }

  const oldParent = child.parentNode;
  if (oldParent !== null) {
    detach(oldParent, child);
  }
  const parentState = nodeState(parent);
  const childState = nodeState(child);
  const tracker = journalFor(parent)?.nodes;
  if (tracker !== undefined) {
    wake(tracker, parentState, parent);
    wake(tracker, childState, child);
  }
  const siblings = childList(parent, parentState) ?? (parentState.children = []);
  const index = before === null ? siblings.length : childIndex(before);
  if (before !== null) rangesAfterInsert(parent, index);
  siblings.splice(index, 0, child);
  childState.place = index;
  matchVersion++;
  childListChanged(parentState, childState);
  childState.parent = parent;
  if (childState.reacts) noteReacting(parent);

  const owner = implementsNode(parent, Document) ? parent : parent.ownerDocument;
  if (owner !== child.ownerDocument) {
    const pending = [child];
    while (pending.length !== 0) {
      const node = pending.pop()!;
      const state = nodeState(node);
      const children = childrenOf(node);
      state.owner = owner;
      for (const descendant of children) {
        pending.push(descendant);
      }
      if (state.shadow !== undefined) pending.push(state.shadow);
    }
  }
}

function applyAttribute(node: Node, atom: JournalAtom, value: string | null): void {
  if (!implementsNode(node, Element)) {
    throw new Error("Journal attributes require an element");
  }
  let name = atom.text;
  let namespace = "";
  let localName = name;
  if (atom.kind === AtomKind.QualifiedAttribute) {
    const separator = atom.text.indexOf("\0");
    namespace = atom.text.slice(0, separator);
    name = atom.text.slice(separator + 1);
    localName = name.slice(name.indexOf(":") + 1);
  }

  const key = attributeKey(namespace, localName);
  if (value === null) {
    nodeState(node).attributes?.delete(key);
    matchVersion++;
  } else {
    const prefix = namespace !== "" && name.includes(":") ? name.slice(0, name.indexOf(":")) : null;
    storeAttribute(node, new Attribute(attributeName(name, localName, prefix, namespace || null), value));
  }
  if (implementsNode(node, HTMLImageElement) && namespace === "" && localName === "src") node[imageSourceChanged]();
}

export function createDocument(journal: Journal): Document {
  return new Document(journal, 0, 0, undefined, true);
}

/** NodeId of a packed stylesheet is also its sheet id. Internal to vellium-dom. */
export function packedSheetOwner(document: Document, sheetId: number): Element | undefined {
  return documents.get(document)!.sheetOwners.get(sheetId);
}

/** Called by vellium-js with batches already validated by vellium-journal. */
export function bootstrapDocument(
  journal: Journal,
  documentId: number,
  quirks: QuirksMode,
  batches: readonly BootstrapBatch[],
): Document {
  journal.expectFresh();
  const allocator = { nextSlot: (documentId & MAX_SLOT) + 1 };
  const document = new Document(journal, documentId, quirks, allocator, true);
  // Registry holdings include the node tracker and its realm. Retire both with this journal.
  journal.nodes = createTracker(journal, documentId);
  rememberNode(journal, nodeState(document), document);
  const byId = new Map<number, Node>([[documentId, document]]);
  const atoms = new Map<number, JournalAtom>();
  const sheetOwners = documents.get(document)!.sheetOwners;
  const add = (id: number, node: Node) => {
    byId.set(id, node);
    if (implementsNode(node, Document)) rememberNode(journal, nodeState(node), node);
    allocator.nextSlot = Math.max(allocator.nextSlot, (id & MAX_SLOT) + 1);
  };
  const node = (id: number) => byId.get(id)!;

  for (const [records, strings] of batches) {
    const view = new DataView(records);
    for (let offset = 0; offset < view.byteLength; offset += RECORD_BYTES) {
      const a = view.getUint32(offset + 4, true);
      const b = view.getUint32(offset + 8, true);
      const c = view.getUint32(offset + 12, true);
      const opcode = view.getUint8(offset);
      switch (opcode) {
        case Opcode.DefineAtom:
          atoms.set(a, { kind: c as JournalAtom["kind"], text: strings[b] });
          break;
        case Opcode.CreateElement: {
          const name = atoms.get(b)!.text;
          const namespace = c === 0 ? null : atoms.get(c)!.text;
          add(a, createElementObject(name, namespace, a, document));
          break;
        }
        case Opcode.CreateText:
          add(a, new Text(strings[b], document, a));
          break;
        case Opcode.CreateNode:
          if (b === NodeType.Document) {
            add(a, new Document(journal, a, quirks, allocator));
          } else if (b === NodeType.DocumentType) {
            add(a, new DocumentType(a, document, strings[c]));
          } else if (b === NodeType.Comment) {
            add(a, new Comment(strings[c], document, a));
          } else {
            const created = new DocumentFragment(document, a);
            if (c !== NO_STRING) {
              const template = node(c);
              if (!implementsNode(template, TemplateElement) || templateContents.has(template)) {
                throw new Error("Invalid owner of a template content fragment");
              }
              templateContents.set(template, created);
              nodeState(created).templateContent = true;
            }
            add(a, created);
          }
          break;
        case Opcode.Insert:
          insert(node(a), node(b), c === 0 ? null : node(c));
          break;
        case Opcode.Remove:
          detach(node(a), node(b));
          break;
        case Opcode.SetAttr:
        case Opcode.RemoveAttr:
          applyAttribute(node(a), atoms.get(b)!, opcode === Opcode.SetAttr ? strings[c] : null);
          break;
        case Opcode.SetText:
          if (nodeState(node(a)).value === null) {
            throw new Error("Journal text update requires a text or comment node");
          }
          nodeState(node(a)).value = strings[b];
          break;
        case Opcode.SheetInsert:
        case Opcode.SheetDelete: {
          const owner = node(a);
          if (!isSheetOwner(owner)) throw new Error("Packed stylesheet requires an owning style or link element");
          sheetOwners.set(a, owner);
          const state = backing(owner);
          if (opcode === Opcode.SheetInsert ? b > state.count : b >= state.count) {
            throw new Error("Packed stylesheet rule index is out of bounds");
          }
          state.count += opcode === Opcode.SheetInsert ? 1 : -1;
          state.raw = true;
          break;
        }
        case Opcode.Release:
          if (node(a).parentNode !== null || node(a).firstChild !== null ||
              nodeState(node(a)).templateContent) {
            throw new Error("Cannot release a linked node during bootstrap");
          }
          byId.delete(a);
          journal.nodes!.slots[a & MAX_SLOT] = undefined;
          sheetOwners.delete(a);
          break;
        default:
          throw new Error(`Unexpected opcode ${opcode} in a packed static document`);
      }
    }
  }

  for (const owner of descendants(document)) {
    if (implementsNode(owner, Element) && constrainable.has(owner.localName)) formHooks.parsed(owner);
    if (implementsNode(owner, HTMLStyleElement)) {
      const state = backing(owner);
      state.text = styleText(owner);
      state.raw ||= state.text !== "";
      if (/@import/i.test(state.text)) (documents.get(document)!.importers ??= []).push(owner);
    }
  }
  // The Rust bridge is registered after bootstrap. A large editable subtree
  // may fill a journal batch, so publish its inherited state during install.
  for (const item of byId.values()) {
    if (implementsNode(item, Element) && item.namespaceURI === HTML_NAMESPACE && item.hasAttribute("contenteditable")) {
      (documents.get(document)!.packedEditingRoots ??= []).push(item);
    }
    if (implementsNode(item, HTMLSelectElement)) (documents.get(document)!.packedSelects ??= []).push(item);
  }
  journal.restoreAtoms(atoms);
  return document;
}

/**
 * Gives each interface prototype that lacks one the @@toStringTag Web IDL
 * defines, the interface's name, so Object.prototype.toString names DOM
 * objects as Chromium does ("[object HTMLUnknownElement]", "[object Text]").
 */
function tagInterfaces(interfaces: Record<string, unknown>): void {
  for (const [name, type] of Object.entries(interfaces)) {
    if (typeof type !== "function" || typeof type.prototype !== "object" || type.prototype === null) continue;
    if (!Object.hasOwn(type.prototype, Symbol.toStringTag)) {
      Object.defineProperty(type.prototype, Symbol.toStringTag, { value: name, configurable: true });
    }
  }
}

/** Installs the Node-test realm around a supplied document or an empty HTML tree. */
export function installDOM(global: Record<PropertyKey, unknown>, supplied?: Document, options?: { url?: string; fallbackBase?: string; parent?: FrameWindow; top?: FrameWindow; frameElement?: HTMLIFrameElement }): Document {
  const document = supplied ?? createDocument(new Journal(buffer => new DataView(buffer).getUint32(0, true) / RECORD_BYTES));
  realmDocument = document;
  const state = documents.get(document)!;
  state.ready = "loading";
  const { view, windowType } = installDocumentWindow(global, windowNamedProperties(document));
  state.view = view;
  if (state.packedEditingRoots) {
    for (const root of state.packedEditingRoots) updateEditability(root, isEditable(root.parentElement));
    delete state.packedEditingRoots;
  }
  for (const select of state.packedSelects ?? []) select.parsed();
  delete state.packedSelects;
  observeListenerFlags(state.view, flags => state.journal?.record(Opcode.Listeners, 0, flags, 0));
  if (options?.url !== undefined) state.url = options.url;
  state.frameServiceBase = options?.fallbackBase;
  state.fallbackBase = options?.url === "about:blank#blocked" ? options.url
    : options?.frameElement && (options.url === "about:blank" || options.url === "about:srcdoc")
      ? options.frameElement.ownerDocument.baseURI : options?.fallbackBase;
  installCustomElements(global, document);
  const interfaces = {
    Window: windowType, Node, Element, CharacterData, Text, Comment, DocumentFragment,
    Document, XMLDocument, DOMParser, XMLSerializer, DocumentType, Attr, NamedNodeMap, EventTarget, Event, UIEvent, CompositionEvent, CustomEvent, FocusEvent, MouseEvent, KeyboardEvent,
    PointerEvent, WheelEvent, InputEvent, InputDeviceCapabilities, StyleSheet, SubmitEvent, ToggleEvent, ErrorEvent, PromiseRejectionEvent, BeforeUnloadEvent, ProgressEvent,
    CSSStyleSheet, CSSRule, CSSGroupingRule, CSSConditionRule, CSSContainerRule, CSSLayerBlockRule, CSSLayerStatementRule, CSSMediaRule, CSSSupportsRule, MediaList,
    CSSCounterStyleRule, CSSImportRule, CSSKeyframeRule, CSSKeyframesRule, CSSNamespaceRule, CSSNestedDeclarations, CSSPropertyRule,
    CSSScopeRule, CSSStartingStyleRule,
    CSSFontFaceRule, CSSStyleRule, CSSRuleList, StyleSheetList, HTMLStyleElement, HTMLLinkElement,
    SVGElement, SVGGraphicsElement, SVGSVGElement, ...svgInterfaces, SVGMatrix: DOMMatrix, SVGPoint: DOMPoint, SVGRect: DOMRect, NodeFilter, TreeWalker, NodeIterator, DOMImplementation, Selection,
    AbstractRange, NodeRange, StaticRange, Range,
    AbortController, AbortSignal, DOMException, NodeList, HTMLCollection, DOMTokenList, MutationObserver, MutationRecord, CSSStyleDeclaration,
    HTMLElement, HTMLInputElement, HTMLTextAreaElement, HTMLSelectElement, HTMLOptionElement, HTMLBRElement,
    HTMLDialogElement, HTMLButtonElement, HTMLFormElement, HTMLFormControlsCollection, HTMLOptionsCollection, RadioNodeList, HTMLLabelElement, HTMLIFrameElement, HTMLAnchorElement, HTMLCanvasElement, HTMLImageElement, HTMLUnknownElement, HTMLScriptElement,
    HTMLTemplateElement, ShadowRoot, HTMLSlotElement,
  };
  tagInterfaces(interfaces);
  for (const [name, type] of Object.entries({ ...interfaces, ParentNode })) {
    if (typeof type === "function" && (type === Node || type.prototype instanceof Node)) {
      nodeInterfaces.set(name, type);
      interfaceNames.set(type, name);
    }
  }
  Object.assign(global, interfaces, {
    window: global, self: global, opener: null, document,
    getSelection: () => document.getSelection(),
  });
  installGeometry(global);
  Object.assign(global, { DOMRectList, WebKitCSSMatrix: DOMMatrix });
  for (const type of elementInterfaces) global[type.name] = type;
  function Image(width?: number, height?: number): HTMLImageElement {
    if (new.target === undefined) throw new TypeError("Image requires new");
    const image = document.createElement("img") as HTMLImageElement;
    if (width !== undefined) image.width = width;
    if (height !== undefined) image.height = height;
    return image;
  }
  Image.prototype = HTMLImageElement.prototype;
  global.Image = Image;
  function Audio(src?: string): HTMLElement {
    if (new.target === undefined) throw new TypeError("Audio requires new");
    const audio = document.createElement("audio") as HTMLElement;
    audio.setAttribute("preload", "auto");
    if (src !== undefined) audio.setAttribute("src", src);
    return audio;
  }
  const audioType = htmlElementTypes.get("audio");
  if (audioType !== undefined) {
    Audio.prototype = audioType.prototype;
    global.Audio = Audio;
  }
  function Option(text = "", value?: string, defaultSelected = false, selected = false): HTMLOptionElement {
    if (new.target === undefined) throw new TypeError("Option requires new");
    const option = document.createElement("option") as HTMLOptionElement;
    if (String(text) !== "") option.appendChild(document.createTextNode(String(text)));
    if (value !== undefined) option.value = value;
    if (defaultSelected) option.defaultSelected = true;
    option[selectionState](Boolean(selected));
    return option;
  }
  Object.defineProperty(Option, "length", { value: 0, configurable: true });
  Option.prototype = HTMLOptionElement.prototype;
  global.Option = Option;
  Object.defineProperties(global, {
    frameElement: { get: () => options?.frameElement ?? null, configurable: true, enumerable: true },
    parent: { get: () => options?.parent ?? global, configurable: true, enumerable: true },
    top: { get: () => options?.top ?? global, configurable: true, enumerable: true },
  });
  {
    const view = state.view;
    const host = global.__vellium as {
      logError?(message: string): void;
      locateError?(error: unknown): [string, number, number, string];
      mirrorReportedError?(error: unknown): void;
      notifyScriptError?(error: unknown, filename: string, lineno: number, colno: number, message: string, defaultPrevented: boolean): void;
      reportScriptError?(error: unknown, filename: string, lineno: number, colno: number, message: string): void;
      setRejectionDispatcher?(dispatch: (type: string, promise: Promise<unknown>, reason: unknown, text: string) => boolean): void;
    } | undefined;
    let reporting = false;
    const report = (error: unknown, filename = "", lineno = 0, colno = 0, reported?: string) => {
      if (reported === undefined && filename === "" && lineno === 0 && host?.locateError !== undefined) {
        // An error the page reports itself is located where it was created.
        try { [filename, lineno, colno, reported] = host.locateError(error); } catch { /* a retired frame has no host */ }
      }
      const details = typeof error === "object" && error !== null ? error as Error : undefined;
      const message = reported ?? `Uncaught ${typeof details?.message === "string" ? `${details.name ?? "Error"}: ${details.message}` : String(error)}`;
      const log = (willNotify: boolean) => {
        const text = typeof details?.stack === "string" ? `Uncaught ${details.stack}` : message;
        host?.logError?.(text);
        // Without anything thrown there is only the message.
        const shown = error === null && !message.startsWith("Uncaught ") ? message : error;
        if (willNotify && host?.mirrorReportedError) host.mirrorReportedError(shown);
        else (global.console as { error(error: unknown): void } | undefined)?.error(shown);
      };
      const notify = (prevented: boolean) => {
        try { host?.notifyScriptError?.(error, filename, lineno, colno, message, prevented); } catch { /* a retired frame has no host */ }
      };
      // A failure while an error is being reported fires no event, but the
      // observers (the debugger, native modules) still hear it.
      if (reporting) { log(false); notify(false); return; }
      reporting = true;
      let prevented = false;
      try {
        const event = new ErrorEvent("error", { cancelable: true, error, message, filename, lineno, colno });
        prevented = !dispatchTrustedEvent(view, event);
        if (!prevented) log(true);
      } finally { reporting = false; }
      notify(prevented);
    };
    if (host !== undefined) host.reportScriptError = report;
    host?.setRejectionDispatcher?.((type, promise, reason, text) => {
      const proceed = dispatchTrustedEvent(view, new PromiseRejectionEvent(type, { cancelable: type === "unhandledrejection", promise, reason }));
      if (proceed && type === "unhandledrejection") {
        const stack = (reason as { stack?: unknown } | null)?.stack;
        host.logError?.(typeof stack === "string" && reason instanceof Error ? `Uncaught (in promise) ${stack}` : text);
      }
      return proceed;
    });
    global.reportError ??= function reportError(error: unknown) {
      if (arguments.length === 0) throw new TypeError("reportError requires a value");
      report(error);
    };
  }
  if (options?.frameElement && (options.url === "about:blank" || options.url === "about:blank#blocked") && !document.documentElement) {
    const html = document.appendChild(document.createElement("html"));
    html.append(document.createElement("head"), document.createElement("body"));
  }
  if (supplied === undefined) {
    const id = allocate(document);
    journalFor(document)?.record(Opcode.CreateNode, id, NodeType.DocumentType, "html");
    document.appendChild(new DocumentType(id, document, "html"));
    const root = document.appendChild(document.createElement("html"));
    root.append(document.createElement("head"), document.createElement("body"));
  }
  return document;
}

/** The HTTP(S) base used by native services, including for an inherited origin. */
export function documentServiceBase(document: Document): string { return documents.get(document)!.frameServiceBase ?? document.URL; }

export function fallbackBaseURL(document: Document): string { return documents.get(document)!.fallbackBase ?? document.URL; }

export function setDocumentURL(document: Document, url: string): void {
  documents.get(document)!.url = url;
}

/** Advances startup readiness after the packed scripts have run. */
export function finishDocumentStartup(document: Document): void {
  const state = documents.get(document)!;
  if (state.ready !== "loading") return;
  state.ready = "interactive";
  dispatchTrustedEvent(document, new Event("readystatechange"));
  dispatchTrustedEvent(document, new Event("DOMContentLoaded", { bubbles: true }));
  state.parsed = true;
  completeDocument(document);
}

function completeDocument(document: Document): void {
  const state = documents.get(document)!;
  if (!state.parsed || state.ready !== "interactive" || state.frames?.loads.size) return;
  state.ready = "complete";
  dispatchTrustedEvent(document, new Event("readystatechange"));
  if (state.view !== null) dispatchTrustedEvent(state.view, new Event("load"));
  state.loaded?.();
}


type ParsedName = { namespace: string | null; localName: string; prefix: string | null };
type ParsedNode = (ParsedName & { kind: "element"; attrs: (ParsedName & { value: string })[]; children: ParsedNode[] }) |
  { kind: "text" | "comment"; value: string } |
  { kind: "doctype"; name: string; publicId: string; systemId: string };
type ParsedHtmlDocument = { quirksMode: QuirksMode; nodes: ParsedNode[] };
type XmlParseError = { error: string; line: number; column: number };
type DocumentBindings = {
  os?: HostOS;
  /** The nodes in the form that `readFragment` reads. The context is a node or the name of an HTML element. */
  parseFragment(html: string, context: number | string, inForm?: boolean, defer?: boolean): readonly unknown[];
  /** Says of which nodes `parseFragment` can leave the making to the engine. */
  deferNodes?(elements: readonly string[], attributes: readonly string[]): void;
  createParsed?(ids: Uint32Array, atoms: Uint32Array): readonly unknown[];
  parsedChildren?(id: number): readonly unknown[];
  parsedIds?(id: number): Uint32Array;
  parsedAncestors?(id: number): readonly number[];
  /** Tells that so many nodes were released that never had an object. */
  parsedGone?(count: number): void;
  parseHtml?(html: string): ParsedHtmlDocument;
  parseXml?(xml: string): ParsedNode[] | XmlParseError;
  /** Builds an engine document for a tree with no journal and returns its handle. */
  buildDetached?(batches: ArrayBuffer[], rootId: number, quirks: QuirksMode, isHtml: boolean): number;
  selectDetached?(handle: number, scopeId: number, selector: string, mode: string): unknown;
  dropDetached?(handle: number): void;
  /** Set when the document's HTTP origin provides what the pack does not. */
  servedOrigin?: boolean;
  query(kind: number, id: number, arg?: unknown): unknown;
  scrollOffset(id: number): { left: number; top: number };
  queryNumber(kind: number, id: number, field: number): number;
  // Present only when forced-layout detection is on.
  layoutGeneration?(): number;
  postTask(callback: () => void): void;
};

function qualified({ prefix, localName }: ParsedName): string {
  return prefix === null ? localName : prefix + ":" + localName;
}

function adjacentPosition(element: Element, position: string): { parent: Node; before: Node | null } | null {
  const where = lowerAscii(String(position));
  switch (where) {
    case "beforebegin":
    case "afterend": {
      const { parentNode } = element;
      return parentNode === null ? null : {
        parent: parentNode, before: where === "beforebegin" ? element : element.nextSibling,
      };
    }
    case "afterbegin": return { parent: element, before: element.firstChild };
    case "beforeend": return { parent: element, before: null };
    default: fail("SyntaxError", "Invalid adjacent insertion position");
  }
}

export function parseMarkup(context: Element, html: string): Node[] {
  if (html === "") return [];
  const document = context.ownerDocument;
  const realm = realmDocument === undefined ? undefined : documents.get(realmDocument);
  const bindings = documents.get(document)!.bindings ?? realm?.bindings;
  if (bindings === undefined || realm === undefined) fail("NotSupportedError", "HTML fragment parsing requires the document engine");
  const journal = journalFor(document);
  if (context.namespaceURI === HTML_NAMESPACE) {
    // All that parsing depends on, so the engine need not know the element yet.
    let form: Element | null = context;
    while (form !== null && !(form.localName === "form" && form.namespaceURI === HTML_NAMESPACE)) form = form.parentElement;
    const defer = html.length >= SHORT_HTML && journal?.nodes !== undefined && bindings.createParsed !== undefined &&
      documents.get(document)!.bindings === bindings && !nodeState(context).editable;
    const list = bindings.parseFragment(html, context.localName, form !== null, defer);
    return readFragment(document, journal, list[0] === -1 ? createParsed(document, journal!, bindings, list) : list);
  }
  // The engine parses against a context element it mirrors. A context in a
  // document outside the realm's journal, such as one DOMParser or
  // DOMImplementation made, lends its name and attributes to a stand-in.
  const id = nodeId(journal === realm.journal ? context : parsingContext(context, realmDocument!));
  realm.journal?.flush();
  return readFragment(document, journal, bindings.parseFragment(html, id));
}

/** Too short for enough nodes to leave their making to the engine. */
const SHORT_HTML = 512;

/** HTML elements for which neither their class nor an insertion does more than for any other. */
const elementsForLater = `a abbr address article aside b bdi bdo big blockquote br caption center cite code col colgroup dd del dfn
  div dl dt em figcaption figure font footer h1 h2 h3 h4 h5 h6 header hgroup hr i ins kbd li main mark nav ol p pre q rb rp rt rtc
  ruby s samp search section small span strike strong sub sup table tbody td tfoot th thead time tr tt u ul var wbr`.split(/\s+/);

/** Has the engine make the plain nodes of a fragment, and returns the list of the others and what they hold. */
function createParsed(document: Document, journal: Journal, bindings: DocumentBindings, list: readonly unknown[]): readonly unknown[] {
  let at = 1;
  const next = <T>() => list[at++] as T;
  const ids = new Uint32Array(next<number>());
  for (let index = 0; index < ids.length; index++) ids[index] = allocate(document);
  const atoms = new Uint32Array(next<number>());
  for (let index = 0; index < atoms.length; index++) {
    const kind = next<JournalAtom["kind"]>(), name = next<string>();
    atoms[index] = journal.intern(kind, name);
    if (kind === AtomKind.Tag) deferredNames.tags.add(name);
  }
  for (let count = next<number>(); count > 0; count--) {
    const name = next<string>();
    elementNames.add(name);
    deferredNames.ids.add(name);
  }
  // The engine needs the atoms, and to know that it gets the ids back.
  journal.flush();
  const nodes = bindings.createParsed!(ids, atoms);
  const tracker = journal.nodes!;
  tracker.deferred = true;
  for (const id of ids) tracker.slots[id & MAX_SLOT] = unbuilt;
  return nodes;
}

/** Makes the nodes of a list: a count and then, for each node, its type and
 * its text, or its name, attributes and children. */
function readFragment(document: Document, journal: Journal | null, list: readonly unknown[]): Node[] {
  return asParsed(() => new FragmentReader(document, journal, list).nodes(null));
}

class FragmentReader {
  #at = 0;
  readonly #document: Document;
  readonly #journal: Journal | null;
  readonly #list: readonly unknown[];
  readonly #asleep: DormantTree | undefined;

  /** The nodes that the engine has made are `asleep` with the tree that they are in. */
  constructor(document: Document, journal: Journal | null, list: readonly unknown[], asleep?: DormantTree) {
    this.#document = document;
    this.#journal = journal;
    this.#list = list;
    this.#asleep = asleep;
  }

  /** The nodes that come next. Those that the engine has made have a parent already, unless they are the topmost. */
  nodes(parent: Node | null): Node[] {
    const count = this.#next<number>();
    const nodes = new Array<Node>(count);
    for (let index = 0; index < count; index++) {
      const node = this.#node(parent);
      if (parent !== null) nodeState(node).place = index;
      nodes[index] = node;
    }
    return nodes;
  }

  #next<T>(): T { return this.#list[this.#at++] as T; }

  #node(parent: Node | null): Node {
    const type = this.#next<number>();
    if (type === 0) return this.#made(parent);
    const document = this.#document, journal = this.#journal;
    if (type === TEXT) return new Text(this.#next(), document);
    if (type === NodeType.Comment) return new Comment(this.#next(), document);
    if (type === NodeType.DocumentType) {
      return materialize(document, journal, { kind: "doctype", name: this.#next(), publicId: this.#next(), systemId: this.#next() }, false);
    }
    // An HTML element has only a local name, others have a full one.
    const namespace = type === ELEMENT ? HTML_NAMESPACE : this.#next<string | null>();
    const element = document[createElementInternal](this.#next(), namespace, type === ELEMENT ? null : this.#next());
    for (let count = this.#next<number>(); count > 0; count--) {
      const name = this.#next<string | null>();
      if (name !== null) {
        writeAttribute(element, new Attribute(plainName(name), this.#next()), true);
        continue;
      }
      const attribute = { namespace: this.#next<string | null>(), localName: this.#next<string>(), prefix: this.#next<string | null>() };
      writeParsedAttribute(element, attribute, this.#next());
    }
    return fillParsed(document, journal, element, this.#next(), () => this.#node(null));
  }

  /** The object of a node that the engine has made. */
  #made(parent: Node | null): Node {
    const document = this.#document;
    const id = this.#next<number>();
    const type = this.#next<number>();
    bornIn = parent;
    try {
      if (type === TEXT) return this.#settled(id, new Text(this.#next(), document, id));
      if (type === NodeType.Comment) return this.#settled(id, new Comment(this.#next(), document, id));
      const namespace = type === ELEMENT ? HTML_NAMESPACE : this.#next<string | null>();
      const element = createElementObject(this.#next(), namespace, id, document, type === ELEMENT ? null : this.#next());
      const state = nodeState(element);
      let count = this.#next<number>();
      if (count > 0) {
        // Nothing changes by it, so it takes no `storeAttribute`.
        const attributes = state.attributes = new AttributeList();
        for (; count > 0; count--) {
          const name = plainName(this.#next());
          attributes.set(name.key, new Attribute(name, this.#next()));
        }
      }
      if (this.#list[this.#at] === -1) {
        this.#at++;
        state.children = unbuilt;
      } else if (this.#list[this.#at] === 0) this.#at++;
      else state.children = this.nodes(element);
      return this.#settled(id, element);
    } finally {
      bornIn = null;
    }
  }

  #settled(id: number, node: Node): Node {
    if (this.#asleep !== undefined) {
      this.#journal!.nodes!.slots[id & MAX_SLOT] = this.#asleep;
      this.#asleep.unbuilt--;
    }
    return node;
  }
}

function writeParsedAttribute(element: Element, name: ParsedName, value: string): void {
  const { localName, namespace, prefix } = name;
  writeAttribute(element, new Attribute(attributeName(qualified(name), localName, prefix, namespace), value), true);
}

/** Puts parsed children, which `child` makes one by one, into their new parent. */
function fillParsed(document: Document, journal: Journal | null, element: Element, count: number, child: () => Node): Element {
  // The names are quicker to look at than the classes.
  const { localName } = element;
  const target = localName === "template" && implementsNode(element, TemplateElement) ? element.content! : element;
  const parent = nodeState(target);
  // Each child is new, detached and already belongs to this document.
  for (; count > 0; count--) {
    const item = child();
    const childId = linkFreshChild(target, parent, item);
    journal?.record(Opcode.Insert, parent.id, childId, 0);
    if (parent.editable) updateEditability(item, true);
  }
  if (localName === "select" && implementsNode(element, HTMLSelectElement)) element.parsed();
  return element;
}

function parsingContext(context: Element, realm: Document): Element {
  const standIn = realm[createElementInternal](context.localName, context.namespaceURI, context.prefix);
  for (const attribute of nodeState(context).attributes?.values() ?? []) writeAttribute(standIn, attribute, true);
  for (let ancestor = context.parentElement; ancestor !== null; ancestor = ancestor.parentElement) {
    if (ancestor.namespaceURI === HTML_NAMESPACE && ancestor.localName === "form") {
      realm[createElementInternal]("form", HTML_NAMESPACE, null).appendChild(standIn);
      break;
    }
  }
  return standIn;
}

function materialize(document: Document, journal: Journal | null, node: ParsedNode, markScripts: boolean): Node {
  if (node.kind === "doctype") {
    const id = allocate(document);
    journal?.record(Opcode.CreateNode, id, NodeType.DocumentType, node.name);
    return new DocumentType(id, document, node.name, node.publicId, node.systemId);
  }
  if (node.kind !== "element") {
    return node.kind === "text" ? new Text(node.value, document) : new Comment(node.value, document);
  }
  const element = document[createElementInternal](node.localName, node.namespace, node.prefix);
  if (markScripts && implementsNode(element, HTMLScriptElement)) parserInsertedScripts.add(element);
  for (const attr of node.attrs) writeParsedAttribute(element, attr, attr.value);
  let index = 0;
  return fillParsed(document, journal, element, node.children.length,
    () => materialize(document, journal, node.children[index++], markScripts));
}

/** Makes the objects that are missing in a tree of which the engine is about to go. */
export function keepFrameTree(document: Document): void {
  const tracker = journalFor(document)?.nodes;
  if (tracker !== undefined) buildAll(tracker);
}

/** Disassociate a retired Document while keeping its JS tree readable. */
export function retireFrameDocument(document: Document): void {
  const state = documents.get(document)!;
  state.view = null;
  state.frameOwner = undefined;
  publishSelection(document);
  state.journal = null;
  for (const load of state.frames?.loads.values() ?? []) load.abort();
  state.frames?.loads.clear();
  state.loaded?.();
  state.frames?.children.clear();
  state.frames?.windows.clear();
  state.frames?.names.clear();
  if (state.frames) updateFrameProperties(state.frames, document);
  state.frames = undefined;
}

/** Replay in parser order, pausing at blocking scripts before inserting their following siblings. */
export function frameWriter(document: Document) {
  const state = documents.get(document)!;
  // Navigation calls from the parent. Start the parser in a child-owned job
  // so its first inline script enters the same realm as subsequent scripts.
  return (parsed: ParsedHtmlDocument, active: () => boolean) => Promise.resolve().then(async () => {
    const deferred: HTMLScriptElement[] = [];
    function* insert(parent: Node, items: readonly ParsedNode[]): Generator<HTMLScriptElement> {
      for (const item of items) {
        if (!active()) return;
        const shallow = item.kind === "element" && item.localName !== "template" ? { ...item, children: [] } : item;
        const node = asParsed(() => materialize(document, state.journal, shallow, true));
        parent.appendChild(node);
        if (item.kind !== "element" || implementsNode(node, TemplateElement)) continue;
        yield* insert(node, item.children);
        if (implementsNode(node, HTMLScriptElement)) yield node;
      }
    }
    for (const script of insert(document, parsed.nodes)) {
      const type = script.getAttribute("type")?.trim().toLowerCase();
      if (type && !["module", "text/javascript", "application/javascript"].includes(type)) continue;
      if (type === "module" || (script.hasAttribute("defer") && script.hasAttribute("src"))) deferred.push(script);
      else await state.frameNetwork!.script(script);
    }
    for (const script of deferred) {
      if (!active()) return;
      await state.frameNetwork!.script(script);
    }
    if (!active()) return;
    const done = new Promise<void>(resolve => { state.loaded = resolve; });
    finishDocumentStartup(document);
    await done;
  });
}

function materializeDocument(document: Document, parsed: readonly ParsedNode[], markScripts: boolean): void {
  const parent = nodeState(document);
  for (const child of parsed) {
    const item = materialize(document, null, child, markScripts);
    linkFreshChild(document, parent, item);
  }
}

function buildParserErrorDocument(doc: Document, message: string, line: number, column: number): void {
  const html = doc[createElementInternal]("html", HTML_NAMESPACE, null);
  writeAttribute(html, new Attribute(attributeName("xmlns", "xmlns", null, XMLNS_NAMESPACE), HTML_NAMESPACE), true);
  const body = doc[createElementInternal]("body", HTML_NAMESPACE, null);
  const error = doc[createElementInternal]("parsererror", HTML_NAMESPACE, null);
  writeAttribute(error, new Attribute(STYLE,
    "display: block; white-space: pre; border: 2px solid #c77; padding: 0 1em 0 1em; margin: 1em; background-color: #fdd; color: black"), true);
  const heading = doc[createElementInternal]("h3", HTML_NAMESPACE, null);
  linkFreshChild(heading, nodeState(heading), new Text("This page contains the following errors:", doc));
  const detail = doc[createElementInternal]("div", HTML_NAMESPACE, null);
  writeAttribute(detail, new Attribute(STYLE,
    "font-family:monospace;font-size:12px"), true);
  linkFreshChild(detail, nodeState(detail), new Text(`error on line ${line} at column ${column}: ${message}`, doc));
  const footer = doc[createElementInternal]("h3", HTML_NAMESPACE, null);
  linkFreshChild(footer, nodeState(footer), new Text("Below is a rendering of the page up to the first error.", doc));
  const errorState = nodeState(error);
  linkFreshChild(error, errorState, heading);
  linkFreshChild(error, errorState, detail);
  linkFreshChild(error, errorState, footer);
  linkFreshChild(body, nodeState(body), error);
  linkFreshChild(html, nodeState(html), body);
  linkFreshChild(doc, nodeState(doc), html);
}

export function hasPendingRecords(document: Document): boolean {
  formHooks.settle(document);
  return (journalFor(document)?.hasPendingRecords ?? false) || documents.get(document)!.selected !== undefined ||
    highlightsChanged(document) !== undefined;
}

export function flushDocument(document: Document): void {
  formHooks.settle(document);
  journalFor(document)?.flush();
  const ranges = highlightsChanged(document);
  if (ranges === undefined) return;
  const state = documents.get(document)!;
  state.highlights = ranges;
  state.bindings!.query(24, nodeId(document), ranges);
}

/** The custom highlight ranges that the engine has not been told of yet. */
function highlightsChanged(document: Document): string | undefined {
  const { bindings, highlights = "[]" } = documents.get(document)!;
  if (bindings === undefined) return undefined;
  const ranges = highlightRanges(document);
  return ranges === highlights ? undefined : ranges;
}

function readFromEngine<T>(node: Node, read: (bindings: DocumentBindings, id: number) => T): T {
  const document = ownerOf(node);
  const bindings = documents.get(document)!.bindings ?? documents.find(realmDocument!)?.bindings;
  if (bindings === undefined) fail("NotSupportedError", "Synchronous DOM reads require the document engine");
  const id = nodeId(node);
  flushDocument(document);
  const tracer = journalFor(document)?.layoutTracer;
  return tracer === undefined ? read(bindings, id) : tracer.read(() => read(bindings, id));
}

/** Whether an engine lays the document of `node` out and can be read. */
export function hasLayout(node: Node): boolean {
  return documents.get(ownerOf(node))!.bindings !== undefined;
}

export function nativeRead(node: Node, kind: number, argument?: unknown): unknown {
  return readFromEngine(node, (bindings, id) => bindings.query(kind, kind === 6 ? 0 : id, argument));
}

type DetachedBuild = {
  bindings: DocumentBindings;
  handle: number;
  version: number;
  quirks: QuirksMode;
  html: boolean;
  nodes: Map<number, Node>;
  ids: Map<Node, number>;
};

/** The built engine documents of detached roots, least recently used first. */
const detachedBuilds = new Map<Node, DetachedBuild>();
const MAX_DETACHED_BUILDS = 4;

function dropDetachedBuild(root: Node): void {
  const build = detachedBuilds.get(root);
  if (build === undefined) return;
  detachedBuilds.delete(root);
  build.bindings.dropDetached?.(build.handle);
}

function buildDetached(root: Node, state: DocumentState, bindings: DocumentBindings): DetachedBuild {
  const batches: ArrayBuffer[] = [];
  const tempJournal = new Journal((buffer, length) => {
    batches.push(buffer.slice(0, length));
    return new DataView(buffer).getUint32(0, true) / RECORD_BYTES;
  });
  let nextSlot = 2;
  const allocateTemp = () => nextSlot++;
  const nodes = new Map<number, Node>();
  const ids = new Map<Node, number>();
  const track = (item: Node, id: number) => {
    nodes.set(id, item);
    ids.set(item, id);
  };
  if (implementsNode(root, Document)) {
    track(root, 1);
    for (const child of childrenOf(root)) {
      const childId = recordSubtree(tempJournal, allocateTemp, child, track);
      tempJournal.record(Opcode.Insert, 1, childId, 0);
    }
  } else {
    const childId = recordSubtree(tempJournal, allocateTemp, root, track);
    tempJournal.record(Opcode.Insert, 1, childId, 0);
  }
  tempJournal.flush();
  const handle = bindings.buildDetached!(batches, 1, state.quirks, state.html);
  return { bindings, handle, version: matchVersion, quirks: state.quirks, html: state.html, nodes, ids };
}

function selectDetached(node: Node, selector: string, mode: string): { result: unknown; nodes: Map<number, Node> } {
  const document = ownerOf(node);
  const state = documents.get(document)!;
  const bindings = state.bindings ?? (realmDocument !== undefined ? documents.find(realmDocument)?.bindings : undefined);
  if (bindings?.selectDetached === undefined || bindings.buildDetached === undefined) {
    fail("NotSupportedError", "Synchronous DOM reads require the document engine");
  }
  const root = node.getRootNode();
  let build = detachedBuilds.get(root);
  if (build !== undefined && (build.version !== matchVersion || build.bindings !== bindings || build.quirks !== state.quirks ||
      build.html !== state.html)) {
    dropDetachedBuild(root);
    build = undefined;
  }
  if (build === undefined) {
    // A stale build can never be used again, so free it now instead of waiting for eviction.
    for (const [other, entry] of detachedBuilds) if (entry.version !== matchVersion) dropDetachedBuild(other);
    build = buildDetached(root, state, bindings);
    detachedBuilds.set(root, build);
    if (detachedBuilds.size > MAX_DETACHED_BUILDS) dropDetachedBuild(detachedBuilds.keys().next().value!);
  } else {
    // Move to the most recently used end.
    detachedBuilds.delete(root);
    detachedBuilds.set(root, build);
  }
  try {
    const result = bindings.selectDetached(build.handle, build.ids.get(node) ?? 0, String(selector), mode);
    return { result, nodes: build.nodes };
  } catch (error) {
    if (error instanceof SyntaxError) fail("SyntaxError", error.message);
    throw error;
  }
}

function select(node: Node, selector: string, mode: string): unknown {
  if (journalFor(node) === null) return selectDetached(node, selector, mode).result;
  try {
    return nativeRead(node, 5, { selector: String(selector), mode });
  } catch (error) {
    if (error instanceof SyntaxError) fail("SyntaxError", error.message);
    throw error;
  }
}

function lookupElement(scope: Node, id: number | null, detachedNodes?: Map<number, Node>): Element | null {
  if (id === null) return null;
  if (detachedNodes !== undefined) {
    const node = detachedNodes.get(id);
    return implementsNode(node, Element) ? node : null;
  }
  const journal = journalFor(scope);
  if (journal === null) return null;
  const node = nodeById(journal, id);
  return implementsNode(node, Element) ? node : null;
}

function method(prototype: object, name: string, value: Function): void {
  Object.defineProperty(prototype, name, { value, configurable: true, writable: true });
}

type VisibilityOptions = {
  checkOpacity?: boolean; opacityProperty?: boolean; checkVisibilityCSS?: boolean; visibilityProperty?: boolean;
};

/** Adds APIs that have a synchronous engine backing in the V8 realm. */
export function installDocumentBindings(global: Record<PropertyKey, unknown>, document: Document, bindings: DocumentBindings): void {
  documents.get(document)!.bindings = bindings;
  bindings.deferNodes?.(elementsForLater, ["popover", "popovertarget", "contenteditable"]);
  for (const node of shadowIncludingDescendants(document)) {
    if (implementsNode(node, HTMLInputElement)) syncControl(node, "new");
    syncParts(node);
  }
  const generation = bindings.layoutGeneration;
  const tracer = journalFor(document)?.layoutTracer;
  if (tracer !== undefined && typeof generation === "function") {
    tracer.attach(() => generation.call(bindings));
    const probe = createRenderProbe();
    tracer.attachRender(probe);
    installRenderSignal(global, probe);
  }
  installRangeGeometry(global);
  global.getComputedStyle = function getComputedStyle(element: Element, pseudo: string | null = null): CSSStyleDeclaration {
    if (!implementsNode(element, Element)) throw new TypeError("Expected an Element");
    const selector = pseudo === null || pseudo === "" ? null : String(pseudo);
    return computedStyle(property => nativeRead(element, 4, { property, pseudo: selector }) as string);
  };
  method(ParentNode.prototype, "querySelector", function querySelector(this: ParentNode, selector: string) {
    if (journalFor(this) === null) {
      const { result, nodes } = selectDetached(this, selector, "first");
      return lookupElement(this, result as number | null, nodes);
    }
    return lookupElement(this, select(this, selector, "first") as number | null);
  });
  method(ParentNode.prototype, "querySelectorAll", function querySelectorAll(this: ParentNode, selector: string) {
    if (journalFor(this) === null) {
      const { result, nodes } = selectDetached(this, selector, "all");
      const matches = (result as number[]).map(id => lookupElement(this, id, nodes)).filter((node): node is Element => node !== null);
      return new NodeList(() => matches);
    }
    const ids = select(this, selector, "all") as number[];
    const matches = ids.map(id => lookupElement(this, id)).filter((node): node is Element => node !== null);
    return new NodeList(() => matches);
  });
  mixParentNode();
  method(Element.prototype, "matches", function matches(this: Element, selector: string) {
    return select(this, selector, "match");
  });
  method(Element.prototype, "webkitMatchesSelector", function webkitMatchesSelector(this: Element, selector: string) {
    return select(this, selector, "match");
  });
  method(Element.prototype, "closest", function closest(this: Element, selector: string) {
    if (journalFor(this) === null) {
      const { result, nodes } = selectDetached(this, selector, "closest");
      return lookupElement(this, result as number | null, nodes);
    }
    return lookupElement(this, select(this, selector, "closest") as number | null);
  });
  method(Element.prototype, "checkVisibility", function checkVisibility(this: Element, options: VisibilityOptions = {}) {
    const read = (element: Element, property: string) => nativeRead(element, 4, { property, pseudo: null }) as string;
    if (!this.isConnected || read(this, "display") === "contents") return false;
    if ((options.checkVisibilityCSS || options.visibilityProperty) && read(this, "visibility") !== "visible") return false;
    const opacity = Boolean(options.checkOpacity || options.opacityProperty);
    for (let element: Element | null = this; element !== null; element = flatParentElement(element)) {
      if (unslotted(element) || read(element, "display") === "none" || opacity && Number(read(element, "opacity")) === 0) return false;
    }
    return true;
  });
  method(Element.prototype, "getBoundingClientRect", function getBoundingClientRect(this: Element) {
    return DOMRect.fromRect(nativeRead(this, 1) as Rect);
  });
  method(Element.prototype, "getClientRects", function getClientRects(this: Element) {
    return rectList(nativeRead(this, 2) as Rect[]);
  });
  // A hit inside a shadow tree shows as the host to a tree that cannot see into it.
  const elementFromPoint = function elementFromPoint(this: Document | ShadowRoot, x: number, y: number) {
    x = Number(x);
    y = Number(y);
    if (!Number.isFinite(x) || !Number.isFinite(y)) return null;
    const hit = lookupElement(this, nativeRead(ownerOf(this), 6, { x, y }) as number | null);
    if (hit !== null && isDrawn(hit)) return elementsFromPoint.call(this, x, y)[0] ?? null;
    return hit === null ? null : retarget(hit, this) as Element;
  };
  method(Document.prototype, "elementFromPoint", elementFromPoint);
  method(ShadowRoot.prototype, "elementFromPoint", elementFromPoint);
  const elementsFromPoint = function elementsFromPoint(this: Document | ShadowRoot, x: number, y: number) {
    x = Number(x);
    y = Number(y);
    if (!Number.isFinite(x) || !Number.isFinite(y)) {
      throw new TypeError("Failed to execute 'elementsFromPoint' on 'Document': The provided double value is non-finite.");
    }
    const owner = ownerOf(this);
    const found: Element[] = [];
    for (const id of nativeRead(owner, 21, { x, y }) as number[]) {
      const hit = lookupElement(this, id);
      for (const part of hit === null ? [] : isDrawn(hit) ? svgHits(hit, { x, y }) : [hit]) {
        const visible = retarget(part, this) as Element;
        if (!found.includes(visible)) found.push(visible);
      }
    }
    // A point in the viewport always reaches the root element, last.
    const view = owner.defaultView as unknown as { innerWidth: number; innerHeight: number } | null;
    const root = owner.documentElement;
    if (root !== null && view !== null && x >= 0 && y >= 0 && x < view.innerWidth && y < view.innerHeight && !found.includes(root)) {
      found.push(root);
    }
    return found;
  };
  method(Document.prototype, "elementsFromPoint", elementsFromPoint);
  method(ShadowRoot.prototype, "elementsFromPoint", elementsFromPoint);
  for (const [index, name] of [
    "offsetTop", "offsetLeft", "offsetWidth", "offsetHeight", "clientTop", "clientLeft",
    "clientWidth", "clientHeight", "scrollWidth", "scrollHeight",
  ].entries()) {
    Object.defineProperty(index < 4 ? HTMLElement.prototype : Element.prototype, name, {
      get(this: Element) { return readFromEngine(this, (bindings, id) => bindings.queryNumber(3, id, index + 1)); },
      configurable: true, enumerable: true,
    });
  }
  Object.defineProperty(HTMLElement.prototype, "offsetParent", {
    get(this: HTMLElement) {
      const { offsetParent } = nativeRead(this, 3) as { offsetParent: number | null };
      const parent = lookupElement(this, offsetParent);
      return parent === null ? null : retarget(parent, this);
    },
    configurable: true, enumerable: true,
  });
}

/** Resolve the full wire ID against the live DOM rather than a recycled slot. */
export function connectedNode(document: Document, id: number): Node | null {
  const journal = journalFor(document);
  if (journal === null) return null;
  const node = nodeById(journal, id);
  return node?.isConnected && ownerOf(node) === document ? node : null;
}

/** The node that input for a node goes to, which is an open modal dialog for all that is outside of it. */
export function connectedInputTarget(document: Document, id: number): Node | null {
  const node = connectedNode(document, id);
  if (node === null) return null;
  const modal = documents.find(document)?.modalDialogs?.at(-1);
  return modal && !flatTreeContains(modal, node) ? modal : node;
}

const isDrawn = (node: Node | null): node is SVGSVGElement => implementsNode(node, SVGSVGElement) && hasLayout(node);

/**
 * What draws knows an SVG as one box, so the engine tells which parts of it are at a point.
 * The SVG itself comes last, unless only its parts take the pointer.
 */
function svgHits(svg: SVGSVGElement, { x, y }: { x: number; y: number }): Element[] {
  const parts = (nativeRead(svg, 27, { x, y }) as number[]).map(id => connectedNode(ownerOf(svg), id));
  let through = nativeRead(svg, 4, { property: "pointer-events", pseudo: null }) === "none";
  for (let node: Element | null = svg; node !== null && !through; node = flatParentElement(node)) through = node.hasAttribute("inert");
  return [...parts, through ? null : svg].filter((part): part is Element => part !== null);
}

/** The node under the pointer. Where only parts of an SVG take the pointer, what is below the SVG gets it between them. */
export function pointedAt(document: Document, id: number, { x, y }: { x: number; y: number }): Node | null {
  const node = connectedInputTarget(document, id);
  if (!isDrawn(node)) return node;
  const [part] = svgHits(node, { x, y });
  if (part !== undefined) return connectedInputTarget(document, nodeId(part));
  for (const below of nativeRead(document, 21, { x, y }) as number[]) {
    const other = connectedInputTarget(document, below);
    const [hit] = isDrawn(other) ? svgHits(other, { x, y }) : [other];
    if (hit !== undefined && hit !== null) return hit;
  }
  return document.documentElement;
}

export function onInputDetach(document: Document, handler: (node: Node) => void): void {
  documents.get(document)!.inputDetached = handler;
}

export function onInputWindowBlur(document: Document, handler: () => void): void {
  documents.get(document)!.inputWindowBlur = handler;
}

const scrollBits = new DataView(new ArrayBuffer(4));

function floatBits(value: number): number {
  scrollBits.setFloat32(0, value, true);
  return scrollBits.getUint32(0, true);
}

export function recordScroll(owner: Document | Element, x: number, y: number): void {
  journalFor(owner)?.record(Opcode.ScrollTo, nodeId(owner), floatBits(x), floatBits(y));
}

export function readScrollOffset(owner: Document | Element): { left: number; top: number } {
  return readFromEngine(owner, (bindings, id) => bindings.scrollOffset(id));
}
