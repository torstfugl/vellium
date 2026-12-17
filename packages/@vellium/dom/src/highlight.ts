// SPDX-License-Identifier: MIT

// The CSS Custom Highlight API. The engine paints the ranges with the
// ::highlight(name) rules, so this module only keeps it told of them.

import { Document, nodeId } from "./document.js";
import { NodeRange } from "./range.js";

const types = ["highlight", "spelling-error", "grammar-error"] as const;

export class Highlight extends Set<NodeRange> {
  #priority = 0;
  #type: typeof types[number] = "highlight";
  constructor(...ranges: NodeRange[]) {
    super();
    for (const range of ranges) this.add(range);
  }
  override add(range: NodeRange): this {
    if (!(range instanceof NodeRange)) throw new TypeError("A Highlight holds ranges");
    return super.add(range);
  }
  get priority(): number { return this.#priority; }
  set priority(value: number) { this.#priority = Number(value) | 0; }
  get type(): string { return this.#type; }
  set type(value: string) {
    const type = types.find(known => known === value);
    if (type !== undefined) this.#type = type;
  }
  override get [Symbol.toStringTag](): string { return "Highlight"; }
}

const internal = Symbol("internal registry");

export class HighlightRegistry extends Map<string, Highlight> {
  constructor(token?: symbol) {
    if (token !== internal) throw new TypeError("Illegal constructor");
    super();
  }
  override set(name: string, highlight: Highlight): this {
    if (!(highlight instanceof Highlight)) throw new TypeError("Expected a Highlight");
    return super.set(String(name), highlight);
  }
  override get [Symbol.toStringTag](): string { return "HighlightRegistry"; }
}

export const highlights = new HighlightRegistry(internal);

/**
 * The ranges to paint in `document`, the topmost last, as the engine takes
 * them. Ranges are live, so the text says whether anything moved.
 */
export function highlightRanges(document: Document): string {
  if (highlights.size === 0) return "[]";
  const ranges = [];
  for (const [name, highlight] of [...highlights].sort(([, a], [, b]) => a.priority - b.priority)) {
    for (const { startContainer: start, startOffset, endContainer: end, endOffset } of highlight) {
      if (start.ownerDocument !== document || !start.isConnected || !end.isConnected) continue;
      if (start !== end || startOffset !== endOffset) ranges.push([name, nodeId(start), startOffset, nodeId(end), endOffset]);
    }
  }
  return JSON.stringify(ranges);
}
