// SPDX-License-Identifier: MIT
// Paste into an editing host.

import { childrenOf, DOMParser, Element, Text } from "../document.js";
import type { Node } from "../document.js";
import { dispatchTrustedEvent, InputEvent } from "../events.js";
import type { DataTransfer } from "../clipboard.js";
import { nodeIndex, StaticRange, type Range } from "../range.js";
import { documentSelection } from "../selection.js";
import { atoms, blockOf, blockTags, computed, documentClip, interchangeNewline, isBlock } from "./copy.js";
import { deleteSelection } from "./delete.js";
import { recordEdit } from "./history.js";
import { editingState } from "./host.js";
import { inLine, onLine, splitText } from "./insert.js";
import { insertParagraph } from "./paragraph.js";
import { adjacent, beside, endsLine, isElement, isLineBreak, isText, preservesSpaces, visibleSpaces } from "./text.js";
import type { CaretPoint as Point } from "./text.js";

/** The pasted content: what joins the caret's line, and what stands between. */
type Pasted = {
  nodes: Node[]; html: boolean;
  /** Whether the end of a block stands before the content, or after it. */
  before?: boolean; after?: boolean;
};

const urlAttributes = new Set(["action", "formaction", "href", "src", "xlink:href"]);
const dropped = new Set(["applet", "base", "embed", "link", "meta", "object", "script", "style", "template", "title"]);

/** Nothing but the placeholder that keeps an empty block open. */
function isEmpty(element: Element): boolean {
  const children = childrenOf(element).filter(child => !isText(child) || child.length !== 0);
  return children.length === 0 || children.length === 1 && isLineBreak(children[0]);
}

/**
 * A line of plain text as nodes. As Chromium does, spaces that collapsing
 * would lose become non-breaking and tabs go in a span that keeps them.
 */
function lineNodes(host: Element, line: string, before: string | null, after: string | null): Node[] {
  const document = host.ownerDocument;
  return visibleSpaces(line, before, after).split(/(\t+)/).filter(part => part !== "").map(part => {
    if (part[0] !== "\t") return document.createTextNode(part);
    const span = document.createElement("span");
    span.setAttribute("style", "white-space:pre");
    span.append(part);
    return span;
  });
}

function plainContent(host: Element, text: string, caret: Point, container: Element): Pasted {
  const lines = text.split("\n");
  const before = adjacent(caret, container, false);
  const after = adjacent(caret, container, true);
  if (lines.length === 1) return { nodes: lineNodes(host, text, before, after), html: false };
  // A leading line break leaves an empty line of its own.
  if (lines[0] === "") lines.unshift("");
  const last = lines.length - 1;
  return {
    html: false,
    nodes: lines.map((line, index) => {
      const block = host.ownerDocument.createElement("div");
      block.append(...lineNodes(host, line, index === 0 ? before : null, index === last ? after : null));
      if (line === "") block.append(host.ownerDocument.createElement("br"));
      return block;
    }),
  };
}

const blank = (node: Node | null): boolean => isText(node) && /^[\t\n\f\r ]*$/.test(node.data);
const blockElement = (node: Node | null): boolean => isElement(node) && blockTags.has(node.localName);

/** Strip what could run script, and the formatting of the markup's source. */
function sanitize(parent: Element, base: string): void {
  for (const node of [...childrenOf(parent)]) {
    if (isText(node)) {
      const indent = blank(node) && node.data.includes("\n") &&
        (blockElement(node.previousSibling) || blockElement(node.nextSibling) ||
         blockElement(parent) && parent.localName !== "body" &&
           (node.previousSibling === null || node.nextSibling === null));
      if (indent) node.remove();
    } else if (node.nodeType === 8) {
      continue;
    } else if (!isElement(node) || dropped.has(node.localName)) {
      node.parentNode!.removeChild(node);
    } else {
      for (const { name, value } of [...node.attributes]) {
        if (name.startsWith("on") || name === "srcdoc") node.removeAttribute(name);
        else if (urlAttributes.has(name)) {
          if (/^javascript:/i.test(value.replace(/[\u0000- ]/g, ""))) node.removeAttribute(name);
          else if (name === "href" || name === "src") {
            const URL = (globalThis as { URL?: new (value: string, base: string) => { href: string } }).URL;
            try { if (URL) node.setAttribute(name, new URL(value, base).href); } catch { /* kept as written */ }
          }
        }
      }
      sanitize(node, base);
    }
  }
}

/** Windows clipboard markup frames the selection with a pair of comments. */
function trimToFragment(body: Element): void {
  const children = childrenOf(body);
  const marker = (name: string) => children.findIndex(node => node.nodeType === 8 && node.textContent?.trim() === name);
  const start = marker("StartFragment");
  const end = marker("EndFragment");
  if (start < 0 || end < start) return;
  for (const node of children.filter((_, index) => index <= start || index >= end)) body.removeChild(node);
}

/** Takes the end of a block that Chromium marks at an edge of the copied markup. */
function takeNewline(body: Element, edge: "firstChild" | "lastChild"): boolean {
  for (let node = body[edge]; node !== null; node = node[edge]) {
    if (!isLineBreak(node) || node.getAttribute("class") !== interchangeNewline) continue;
    node.remove();
    return true;
  }
  return false;
}

function htmlContent(host: Element, html: string): Pasted {
  // Parsed in a document that runs and loads nothing, and cleaned there.
  const body = new DOMParser().parseFromString(html, "text/html").body as unknown as Element;
  trimToFragment(body);
  sanitize(body, host.ownerDocument.baseURI);
  const before = takeNewline(body, "firstChild"), after = takeNewline(body, "lastChild");
  let nodes = [...childrenOf(body)];
  // A bare wrapper around paragraphs adds nothing.
  while (nodes.length === 1 && isElement(nodes[0]) && nodes[0].localName === "div" && nodes[0].attributes.length === 0 &&
         childrenOf(nodes[0]).length > 0 && childrenOf(nodes[0]).every(blockElement)) {
    nodes = [...childrenOf(nodes[0])];
  }
  return { nodes: nodes.map(node => host.ownerDocument.importNode(node, true) as Node), html: true, before, after };
}

/**
 * Drop inline declarations that the content's new surroundings already give
 * it, so markup copied within a page does not pile up styles.
 */
function simplifyStyles(node: Node): void {
  if (!isElement(node)) return;
  const element = node as Element & { style?: CSSDeclarations };
  const style = element.style;
  if (style !== undefined && element.hasAttribute("style")) {
    const written = element.getAttribute("style")!;
    const declared = Array.from({ length: style.length }, (_, index) => style.item(index))
      .map(name => [name, style.getPropertyValue(name), style.getPropertyPriority(name)] as const);
    for (const [name] of declared) style.removeProperty(name);
    const inherited = declared.map(([name]) => computed(element, name));
    const kept = declared.filter(([, value], index) => inherited[index] !== value);
    // Markup that loses nothing keeps its attribute as it was written.
    if (kept.length === declared.length) element.setAttribute("style", written);
    else for (const [name, value, priority] of kept) style.setProperty(name, value, priority);
    if (style.length === 0) element.removeAttribute("style");
  }
  for (const child of [...childrenOf(element)]) simplifyStyles(child);
  if (element.localName === "span" && element.attributes.length === 0) {
    while (element.firstChild) element.parentNode!.insertBefore(element.firstChild, element);
    element.remove();
  }
}

type CSSDeclarations = {
  length: number;
  item(index: number): string;
  getPropertyValue(name: string): string;
  getPropertyPriority(name: string): string;
  setProperty(name: string, value: string, priority?: string): void;
  removeProperty(name: string): string;
};

/** The caret position after the last thing inside a node. */
function endOf(node: Node): Point {
  if (isText(node)) return [node, node.length];
  // The caret stays before a break, and after any other replaced element.
  if (isLineBreak(node)) return [node.parentNode!, nodeIndex(node)];
  if (isElement(node) && atoms.has(node.localName)) return [node.parentNode!, nodeIndex(node) + 1];
  return node.lastChild === null ? [node, 0] : endOf(node.lastChild);
}

/** Split as splitText does, noting the parts to join again. */
function splitNoting(point: Point, texts: Set<Text>): [Node, Node | null] {
  const [parent, next] = splitText(point);
  if (isText(point[0])) {
    texts.add(point[0]);
    if (isText(next)) texts.add(next);
  }
  return [parent, next];
}

/** Split the inline elements around a point, up to `container`. */
function splitUpTo(point: Point, container: Node, texts: Set<Text>): Node | null {
  let [parent, next] = splitNoting(point, texts);
  while (parent !== container) {
    const above: Node = parent.parentNode!;
    if (next === null) next = parent.nextSibling;
    else if (next === parent.firstChild) next = parent;
    else {
      const clone = (parent as Element).cloneNode(false) as Element;
      clone.removeAttribute("id");
      while (next !== null) {
        const following: Node | null = next.nextSibling;
        clone.append(next);
        next = following;
      }
      above.insertBefore(clone, parent.nextSibling);
      next = clone;
    }
    parent = above;
  }
  return next;
}

function insertInline(point: Point, nodes: readonly Node[], texts: Set<Text>): Point {
  if (nodes.length === 0) return point;
  const [parent, next] = splitNoting(point, texts);
  for (const node of nodes) {
    parent.insertBefore(node, next);
    if (isText(node)) texts.add(node);
  }
  return endOf(nodes[nodes.length - 1]);
}

/** The first caret position inside the content that follows a split. */
function startOf(parent: Node, next: Node | null): Point {
  while (isElement(next) && !atoms.has(next.localName) && !isBlock(next) && next.firstChild !== null) {
    [parent, next] = [next, next.firstChild];
  }
  if (isText(next)) return [next, 0];
  return [parent, next === null ? childrenOf(parent).length : nodeIndex(next)];
}

function insertContent(host: Element, caret: Point, pasted: Pasted): { caret: Point; texts: Set<Text>; added: Node[] } {
  const texts = new Set<Text>();
  const container = blockOf(caret[0], host);
  // A list pasted into an item gives it more items.
  const nodes = container.localName !== "li" ? pasted.nodes :
    pasted.nodes.flatMap(node => isElement(node) && /^[ou]l$/.test(node.localName) ? [...childrenOf(node)] : [node]);
  if (nodes.length === 0) return { caret, texts, added: [] };
  const empty = isEmpty(container);
  if (empty) {
    container.replaceChildren();
    caret = [container, 0];
  }
  // Markup keeps its own formatting, so what is around the caret splits.
  const apart = (point: Point): Point => {
    const around: Element[] = [];
    for (let at = isElement(point[0]) ? point[0] : point[0].parentElement!; at !== container; at = at.parentElement!) around.push(at);
    const bare = nodes.every(isText);
    if (!pasted.html || !around.some(element => !bare || !/^(a|code)$/.test(element.localName))) return point;
    const next = splitUpTo(point, container, texts);
    return [container, next === null ? childrenOf(container).length : nodeIndex(next)];
  };
  if (!nodes.some(blockElement)) return { caret: insertInline(apart(caret), nodes, texts), texts, added: [...nodes] };
  if (empty) {
    // A paragraph holds no blocks, and an item no items, so they take its place.
    const inside = container === host || !(/^(p|h[1-6]|pre)$/.test(container.localName) ||
      container.localName === "li" && nodes.every(node => blank(node) || isElement(node) && node.localName === "li"));
    if (inside) container.append(...nodes);
    else {
      for (const node of nodes) container.parentNode!.insertBefore(node, container);
      container.remove();
    }
    for (const node of nodes) if (isText(node)) texts.add(node);
    return { caret: endOf(nodes[nodes.length - 1]), texts, added: [...nodes] };
  }

  // The first and last paragraphs join the text on either side of the caret.
  const middle = [...nodes];
  // Plain lines pasted into a list item become items of their own.
  const joins = (node: Node | undefined): node is Element => isElement(node) &&
    (node.localName === "div" || node.localName === "p" ||
      nodes.length === 1 && /^h[1-6]$/.test(node.localName) && node.localName === container.localName) && (pasted.html || container.localName !== "li");
  const contents = (block: Element): Node[] => {
    if (isEmpty(block)) return [];
    const children = [...childrenOf(block)];
    const style = block.getAttribute("style");
    if (style === null) return children;
    const span = host.ownerDocument.createElement("span");
    span.setAttribute("style", style);
    span.append(...children);
    return [span];
  };
  const hasBefore = adjacent(caret, container, false) !== null;
  const hasAfter = adjacent(caret, container, true) !== null;
  const head: Node[] = [];
  const tail: Node[] = [];
  let joinedFirst = false;
  let joinedLast = false;
  while (middle.length > 0 && !blockElement(middle[0])) head.push(middle.shift()!);
  if (head.length === 0 && hasBefore && joins(middle[0])) {
    head.push(...contents(middle.shift() as Element));
    joinedFirst = true;
  }
  while (middle.length > 0 && !blockElement(middle[middle.length - 1])) tail.unshift(middle.pop()!);
  if (tail.length === 0 && hasAfter && !pasted.after && joins(middle[middle.length - 1]) && !(pasted.html && isEmpty(middle[middle.length - 1] as Element))) {
    tail.push(...contents(middle.pop() as Element));
    joinedLast = true;
  }
  const added = [...head, ...middle, ...tail];

  if (joinedFirst) caret = apart(caret);
  caret = insertInline(caret, head, texts);
  // A lone paragraph merges into the caret's line, and closes it when it was
  // the host's own.
  if (joinedFirst && !joinedLast && middle.length === 0 && tail.length === 0) {
    if (container === host && hasAfter && !pasted.after) {
      let after: Node | null = caret[0] === host ? childrenOf(host)[caret[1]] ?? null : caret[0].nextSibling;
      while (after !== null && !isLineBreak(after) && !(isElement(after) && isBlock(after))) after = after.nextSibling;
      if (after === null || !isLineBreak(after)) host.insertBefore(host.ownerDocument.createElement("br"), after);
    }
    return { caret, texts, added };
  }
  let parent: Node = container;
  let next = splitUpTo(caret, container, texts);
  let right: Element | null = null;
  if (container !== host) {
    // The block itself splits, and plain lines between take its kind.
    right = container.cloneNode(false) as Element;
    right.removeAttribute("id");
    while (next !== null) {
      const following: Node | null = next.nextSibling;
      right.append(next);
      next = following;
    }
    parent = container.parentNode!;
    parent.insertBefore(right, container.nextSibling);
    if (!pasted.html) {
      middle.forEach((line, index) => {
        const block = container.cloneNode(false) as Element;
        block.removeAttribute("id");
        block.append(...childrenOf(line));
        added[added.indexOf(line)] = middle[index] = block;
      });
    }
    next = right;
  }
  for (const node of middle) parent.insertBefore(node, next);
  if (right === null && joinedFirst && joinedLast && middle.length === 0) {
    parent.insertBefore(host.ownerDocument.createElement("br"), next);
  }
  // A block the split left without content goes.
  if (right !== null && !hasBefore && head.length === 0) container.remove();
  const rest: Node = right ?? parent;
  const restNext: Node | null = right === null ? next : right.firstChild;
  let end: Point;
  if (tail.length > 0 || joinedLast) {
    const at = startOf(rest, restNext);
    end = insertInline(at, tail, texts);
  } else end = middle.length > 0 ? endOf(middle[middle.length - 1]) : caret;
  if (right !== null && !hasAfter && tail.length === 0) right.remove();
  return { caret: end, texts, added };
}

/** Join the text nodes the insertion split or brought side by side. */
function mergeText(texts: Set<Text>, caret: Point): Point {
  let [node, offset] = caret;
  const join = (first: Text, second: Text) => {
    if (node === second) [node, offset] = [first, first.length + offset];
    else if (node === second.parentNode && offset > nodeIndex(second)) offset--;
    first.appendData(second.data);
    second.remove();
  };
  for (let text of texts) {
    if (text.parentNode === null) continue;
    const previous = text.previousSibling;
    if (isText(previous)) {
      join(previous, text);
      text = previous;
    }
    const following = text.nextSibling;
    if (isText(following)) join(text, following);
  }
  return [node, offset];
}

function insertRaw(host: Element, caret: Point, text: string): Point {
  const container = blockOf(caret[0], host);
  if (isEmpty(container)) {
    container.replaceChildren();
    caret = [container, 0];
  }
  const [node, offset] = caret;
  if (isText(node)) {
    node.insertData(offset, text);
    return [node, offset + text.length];
  }
  const inserted = host.ownerDocument.createTextNode(text);
  node.insertBefore(inserted, childrenOf(node)[offset] ?? null);
  return [inserted, text.length];
}

/**
 * The default action of a paste whose selection is in an editing host:
 * beforeinput, the insertion in place of the selection, then input.
 */
export function pasteIntoHost(target: Element, text: string | null, html: string | null,
                              transfer: () => DataTransfer, time: number): void {
  const document = target.ownerDocument;
  const clip = documentClip(document);
  if (clip === null || clip.host === null) return;
  const plaintext = editingState(clip.host) === "plaintext-only";
  if (plaintext ? text === null : text === null && html === null) return;
  const normalized = text?.replace(/\r\n?/g, "\n") ?? "";
  const init = {
    inputType: "insertFromPaste", bubbles: true, composed: true,
    ...(plaintext ? { data: text } : { dataTransfer: transfer() }),
  };
  const targetRanges = plaintext ? [] : [new StaticRange(clip.range)];
  if (!dispatchTrustedEvent(target, new InputEvent("beforeinput", { ...init, cancelable: true, targetRanges }), time)) return;
  // A listener may have moved the selection or ended editing.
  const live = documentClip(document);
  if (live === null || live.host === null) return;
  const { host, range } = live;
  if (recordEdit(host, "other", () => insertAtSelection(host, range, normalized, html, plaintext))) {
    dispatchTrustedEvent(host, new InputEvent("input", plaintext ? { ...init, data: normalized } : init), time);
  }
}

/** The end of a block before pasted content: the line breaks at the caret, or the content goes on the next line. */
function breakBefore(host: Element, caret: Point, pasted: Pasted): Point {
  const selection = documentSelection(host.ownerDocument);
  const block = blockOf(caret[0], host);
  const next = beside(caret, block, true);
  const ends = adjacent(caret, block, false) !== null && adjacent(caret, block, true) === null;
  if (ends && isLineBreak(next) && !endsLine(caret, block)) return [next.parentNode!, nodeIndex(next) + 1];
  if (ends && block !== host && block.nextSibling !== null) {
    const place: Point = [block.parentNode!, nodeIndex(block) + 1];
    return pasted.nodes.length === 0 || block.localName === "li" ? onLine(place) : place;
  }
  selection.collapse(...caret);
  insertParagraph(host);
  const line = blockOf(selection.anchorNode!, host);
  if (!ends || line === host || line.localName === "li" || pasted.nodes.length === 0) return [selection.anchorNode!, selection.anchorOffset];
  // Chromium leaves the new block empty and puts the content after it.
  const place: Point = [line.parentNode!, nodeIndex(line) + (pasted.after ? 0 : 1)];
  if (pasted.after) line.remove();
  else line.replaceChildren();
  return place;
}

/** The end of a block after pasted content, with the caret on the line that follows. */
function breakAfter(host: Element, ends: boolean): void {
  const { ownerDocument } = host;
  const selection = documentSelection(ownerDocument);
  const caret: Point = [selection.anchorNode!, selection.anchorOffset];
  const block = blockOf(caret[0], host);
  const loose = block === host || block.localName === "li";
  if (adjacent(caret, block, true) === null && !ends) {
    // What followed the caret is on the next line already.
    let next: Node = block;
    while (next !== host && next.nextSibling === null) next = next.parentNode!;
    selection.collapse(...onLine(next === host ? caret : [next.parentNode!, nodeIndex(next) + 1]));
  } else if (ends && isEmpty(block)) {
    // The empty line of the content is the one that follows.
  } else if (!ends && loose || isElement(beside(caret, block, false)) && adjacent(caret, block, false) === null) {
    const [parent, next] = splitText(caret);
    const line = ownerDocument.createElement("br");
    parent.insertBefore(line, next);
    if (!ends) selection.collapse(...isText(line.nextSibling) ? [line.nextSibling, 0] as const : [parent, nodeIndex(line) + 1] as const);
  } else if (ends && !loose) {
    const line = ownerDocument.createElement("div");
    line.append(ownerDocument.createElement("br"));
    block.parentNode!.insertBefore(line, block.nextSibling);
    selection.collapse(line, 0);
  } else insertParagraph(host);
}

/** Put pasted or dropped content in place of a range. */
export function insertAtSelection(host: Element, range: Range,
                           normalized: string, html: string | null, plaintext: boolean): boolean {
  const selection = documentSelection(host.ownerDocument);
  if (!range.collapsed) deleteSelection(range, host, false);
  if (selection.anchorNode === null || !host.contains(selection.anchorNode)) return false;
  let at: Point = inLine([selection.anchorNode, selection.anchorOffset]);
  if (plaintext || html === null && preservesSpaces(at[0])) {
    selection.collapse(...insertRaw(host, at, normalized));
  } else {
    const container = blockOf(at[0], host);
    const pasted = html === null ? plainContent(host, normalized, at, container) : htmlContent(host, html);
    const ends = adjacent(at, container, true) === null;
    if (pasted.before) at = breakBefore(host, at, pasted);
    const { caret, texts, added } = insertContent(host, at, pasted);
    if (pasted.html) for (const node of added) if (node.parentNode !== null) simplifyStyles(node);
    selection.collapse(...mergeText(texts, caret));
    if (pasted.after) breakAfter(host, ends);
  }
  return true;
}
