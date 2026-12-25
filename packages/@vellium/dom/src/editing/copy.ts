// SPDX-License-Identifier: MIT
// Copy and cut of a document selection, outside text controls.

import { childrenOf, Element, implementsNode, nativeRead, Text } from "../document.js";
import type { Document, Node } from "../document.js";
import { dispatchTrustedEvent, InputEvent } from "../events.js";
import { newRange, nodeIndex, StaticRange } from "../range.js";
import type { Range } from "../range.js";
import { documentSelection } from "../selection.js";
import { deleteSelection } from "./delete.js";
import { recordEdit } from "./history.js";
import { inLine, onLine } from "./insert.js";
import { editingHostFor, editingState } from "./host.js";
import { beside, endsLine } from "./text.js";
import type { CaretPoint } from "./text.js";

export type DocumentClip = {
  /** Where the copy or cut event goes: the element the selection starts in. */
  target: Element;
  range: Range;
  /** The editing host a cut deletes from; null leaves the document alone. */
  host: Element | null;
};

const voidElements = new Set(["area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "source", "track", "wbr"]);
export const unserialized = new Set(["head", "noscript", "script", "style", "template"]);
export const atoms = new Set(["audio", "br", "canvas", "embed", "hr", "iframe", "img", "input", "object", "select", "textarea", "video"]);
export const blockTags = new Set("address article aside blockquote body dd details dialog div dl dt fieldset figcaption figure footer form h1 h2 h3 h4 h5 h6 header hgroup hr html li main menu nav ol p pre section summary table tbody td tfoot th thead tr ul".split(" "));
// Formatting around the whole selection that its markup keeps.
const formatting = new Set("a b code del em h1 h2 h3 h4 h5 h6 i ins mark pre s small strong sub sup u".split(" "));
// The inherited and text properties Chromium writes on copied markup.
const copiedProperties = ["color", "font-family", "font-size", "font-style", "font-variant-ligatures", "font-variant-caps",
  "font-weight", "letter-spacing", "orphans", "text-align", "text-indent", "text-transform", "widows", "word-spacing",
  "-webkit-text-stroke-width", "white-space", "text-decoration-thickness", "text-decoration-style", "text-decoration-color"];

export function computed(element: Element, property: string): string {
  try {
    return nativeRead(element, 4, { property, pseudo: null }) as string;
  } catch {
    // A DOM without layout knows only the inline style.
    return (element as Element & { style?: { getPropertyValue(name: string): string } }).style?.getPropertyValue(property) ?? "";
  }
}

export function isBlock(element: Element): boolean {
  const display = computed(element, "display");
  return display === "" ? blockTags.has(element.localName) : !/^(inline|contents|none|ruby)/.test(display);
}

function following(node: Node): Node | null {
  for (let current: Node | null = node; current !== null; current = current.parentNode) {
    if (current.nextSibling !== null) return current.nextSibling;
  }
  return null;
}

/** The element of the first text the range covers, or of its start. */
function startElement(document: Document, range: Range): Element {
  const { startContainer, startOffset } = range;
  const own = implementsNode(startContainer, Element) ? startContainer : startContainer.parentElement;
  const fallback = own ?? document.body ?? document.documentElement!;
  if (range.collapsed || implementsNode(startContainer, Text) && startOffset < startContainer.length) return fallback;
  let node: Node | null = implementsNode(startContainer, Text) ? following(startContainer) :
    childrenOf(startContainer)[startOffset] ?? following(startContainer);
  while (node !== null && range.intersectsNode(node)) {
    if (implementsNode(node, Text) && /[^\t\n\f\r ]/.test(node.data) && node.parentElement) return node.parentElement;
    node = childrenOf(node)[0] ?? following(node);
  }
  return fallback;
}

/** The document selection as copy and cut see it, if the document has one. */
export function documentClip(document: Document): DocumentClip | null {
  const selection = documentSelection(document);
  if (selection.rangeCount === 0) return null;
  const selected = selection.getRangeAt(0);
  const host = editingHostFor(selected.startContainer);
  let range: Range;
  if (host !== null && selected.collapsed) {
    // A caret between blocks is on the line where it shows.
    const [node, offset] = inLine([selected.startContainer, selected.startOffset]);
    range = newRange(document, node, offset, node, offset);
  } else range = selected.cloneRange();
  return {
    target: startElement(document, range), range,
    host: host !== null && host === editingHostFor(range.endContainer) ? host : null,
  };
}

const escapeText = (text: string): string => text.replace(/&/g, "&amp;").replace(/ /g, "&nbsp;").replace(/</g, "&lt;").replace(/>/g, "&gt;");
const escapeAttribute = (text: string): string => escapeText(text).replace(/"/g, "&quot;");

/** What an element's own tag already says. */
const ownStyles: Record<string, string[]> = {
  a: ["color", "text-decoration-thickness", "text-decoration-style", "text-decoration-color"], b: ["font-weight"], strong: ["font-weight"],
  i: ["font-style"], em: ["font-style"], h1: ["font-size", "font-weight"], h2: ["font-size", "font-weight"], h3: ["font-size", "font-weight"],
  h4: ["font-size", "font-weight"], h5: ["font-size", "font-weight"], h6: ["font-size", "font-weight"],
};
// What Chromium wraps around text copied from inside it.
const wrappers = new Set("a b em h1 h2 h3 h4 h5 h6 i li ol pre s strike strong u ul".split(" "));

function styleText(element: Element, own = true): string {
  return copiedProperties.map(property => {
    if (!own && ownStyles[element.localName]?.includes(property)) return "";
    const value = computed(element, property);
    return value === "" ? "" : `${property}: ${value};`;
  }).filter(Boolean).join(" ");
}

function openTag(element: Element, style: string): string {
  let markup = "<" + element.localName;
  let styled = style === "";
  for (const { name, value } of element.attributes) {
    if (name.startsWith("on")) continue;
    const merged = name === "style" && !styled ? `${value.replace(/;\s*$/, "")}${value.trim() ? "; " : ""}${style}` : value;
    styled ||= name === "style";
    markup += ` ${name}="${escapeAttribute(merged)}"`;
  }
  if (!styled) markup += ` style="${escapeAttribute(style)}"`;
  return markup + ">";
}

/** The class of the line break that Chromium writes for the end of a selected block that has no markup of its own. */
export const interchangeNewline = "Apple-interchange-newline";
const newline = `<br class="${interchangeNewline}">`;

/** The first caret position after a block, at text that shows or at an atom. */
function afterBlock(block: Element): CaretPoint | null {
  for (let node = following(block); node !== null;) {
    if (implementsNode(node, Text)) {
      const shown = node.data.search(/[^\t\n\f\r ]/);
      if (shown >= 0) return [node, shown];
    } else if (implementsNode(node, Element)) {
      if (atoms.has(node.localName)) return [node.parentNode!, nodeIndex(node)];
      if (unserialized.has(node.localName) || computed(node, "display") === "none") {
        node = following(node);
        continue;
      }
    }
    node = childrenOf(node)[0] ?? following(node);
  }
  return null;
}

/**
 * The selected content without the ends of blocks at its edges, which
 * markup would lose: that of a block the selection starts at the end of,
 * and that of the last block, if the selection ends where the next starts.
 */
function selectedLines(range: Range): { content: Range; before: boolean; after: boolean } {
  const { startContainer, startOffset, endContainer, endOffset } = range;
  const unchanged = { content: range, before: false, after: false };
  const document = implementsNode(startContainer, Element) ? startContainer.ownerDocument : startContainer.parentElement?.ownerDocument;
  const root = document?.documentElement;
  if (!root || range.collapsed || !root.contains(startContainer) || !root.contains(endContainer)) return unchanged;
  let start = onLine([startContainer, startOffset]);
  let end = onLine([endContainer, endOffset]);
  const last = blockOf(end[0], root);
  const first = beside(end, last, true);
  if (first !== null && !implementsNode(first, Element)) end = [first.node, first.offset];
  const until = (point: CaretPoint): boolean => newRange(document!, ...end, ...end).comparePoint(...point) <= 0;
  let before = false;
  const block = blockOf(start[0], root);
  if (!block.contains(end[0]) && endsLine(start, block)) {
    const next = afterBlock(block);
    if (next !== null && until(next)) [start, before] = [next, true];
  }
  const previous = beside(end, last, false);
  // Where the line of the end starts, if the selection starts before that.
  const edge: CaretPoint | null = previous === null ? [last, 0] :
    implementsNode(previous, Element) && isBlock(previous) && previous.localName !== "br" ? [previous.parentNode!, nodeIndex(previous) + 1] : null;
  let after = false;
  let blank = false;
  if (edge !== null && newRange(document!, ...edge, ...edge).comparePoint(...start) < 0) {
    // The placeholder of an empty block is its end.
    if (implementsNode(first, Element) && first.localName === "br") {
      end = [first.parentNode!, nodeIndex(first) + 1];
      blank = true;
    } else after = true;
  }
  return before || after || blank ? { content: newRange(document!, ...start, ...end), before, after } : unchanged;
}

/** The selected markup, carrying the styles it had where it was. */
export function selectionMarkup(selected: Range): string {
  const { content: range, before, after } = selectedLines(selected);
  if (before && range.collapsed) return newline;
  // The end of the block before stands right before the first content.
  let opening = before ? newline : "";
  const opened = (markup: string): string => {
    const all = opening + markup;
    opening = "";
    return all;
  };
  const markup = rangeMarkup(range, opened);
  return markup + (after ? newline : "");
}

function rangeMarkup(range: Range, opened: (markup: string) => string): string {
  function serialize(node: Node, top: boolean): string {
    if (!range.intersectsNode(node)) return "";
    if (implementsNode(node, Text)) {
      const data = node.data.slice(node === range.startContainer ? range.startOffset : 0,
        node === range.endContainer ? range.endOffset : node.length);
      if (data === "") return "";
      const parent = node.parentElement;
      return opened(top && parent ? `<span style="${escapeAttribute(styleText(parent))}">${escapeText(data)}</span>` : escapeText(data));
    }
    if (!implementsNode(node, Element) || unserialized.has(node.localName) || computed(node, "display") === "none" ||
        computed(node, "user-select") === "none") return "";
    const children = childrenOf(node).map(child => serialize(child, false)).join("");
    if (voidElements.has(node.localName)) return opened(openTag(node, top ? styleText(node) : ""));
    // An element the range only touches adds nothing.
    if (children === "" && (node.contains(range.startContainer) || node.contains(range.endContainer))) return "";
    return openTag(node, top ? styleText(node) : "") + children + `</${node.localName}>`;
  }
  const common = range.commonAncestorContainer;
  if (implementsNode(common, Text)) {
    const around: Element[] = [];
    for (let element = common.parentElement; element !== null && wrappers.has(element.localName) && element !== editingHostFor(element);
         element = element.parentElement) around.push(element);
    if (around.length === 0) return serialize(common, true);
    return around.reduce((markup, element, index) =>
      openTag(element, index === around.length - 1 ? styleText(element, false) : "") + markup + `</${element.localName}>`, serialize(common, false));
  }
  let markup = childrenOf(common).map(child => serialize(child, true)).join("");
  for (let element = implementsNode(common, Element) ? common : null; element !== null && (formatting.has(element.localName) || /^[ou]l$/.test(element.localName));
       element = element.parentElement) {
    markup = openTag(element, styleText(element)) + markup + `</${element.localName}>`;
  }
  return markup;
}

export function blockOf(node: Node, host: Element): Element {
  let element = implementsNode(node, Element) ? node : node.parentElement!;
  while (element !== host && !isBlock(element)) element = element.parentElement!;
  return element;
}

/** The editing part of a cut, once the clipboard holds the selection. */
export function cutSelection(clip: DocumentClip, time: number): void {
  const plaintext = clip.host !== null && editingState(clip.host) === "plaintext-only";
  const init = { inputType: "deleteByCut", bubbles: true, composed: true };
  const before = new InputEvent("beforeinput", { ...init, cancelable: true, targetRanges: plaintext ? [] : [new StaticRange(clip.range)] });
  if (!dispatchTrustedEvent(clip.target, before, time)) return;
  // A listener may have moved the selection or ended editing.
  const live = documentClip(clip.target.ownerDocument);
  if (live === null || live.host === null || live.range.collapsed) return;
  const { host, range } = live;
  recordEdit(host, "other", () => { deleteSelection(range, host); return true; });
  dispatchTrustedEvent(live.host, new InputEvent("input", init), time);
}
