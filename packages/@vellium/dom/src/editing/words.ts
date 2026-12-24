// SPDX-License-Identifier: MIT
// Words and paragraphs in the value of a text field.

import { lineEnd, lineStart } from "./characters.js";

let wordSegmenter: Intl.Segmenter | undefined;

type Part = { segment: string; index: number; isWordLike?: boolean };

function partsOf(value: string): Iterable<Part> {
  // V8 embeddings without ICU still group marks with their base character.
  return typeof Intl !== "undefined" && typeof Intl.Segmenter === "function"
    ? (wordSegmenter ??= new Intl.Segmenter(undefined, { granularity: "word" })).segment(value)
    : Array.from(value.matchAll(/[\p{L}\p{M}\p{N}_]+|\s+|[^\s\p{L}\p{M}\p{N}_]+/gu),
        m => ({ segment: m[0], index: m.index, isWordLike: /^[\p{L}\p{M}\p{N}_]/u.test(m[0]) }));
}

/**
 * Where a move by a word from an offset ends. On Windows a move forward goes
 * past the spaces after it too. A line break is passed on its own.
 */
export function moveWord(text: string, from: number, forward: boolean, windows: boolean): number {
  if (forward ? text[from] === "\n" : text[from - 1] === "\n") return from + (forward ? 1 : -1);
  const first = lineStart(text, from);
  const value = text.slice(first, forward ? lineEnd(text, from) : from);
  if (!forward && /^\s+$/u.test(value)) return Math.max(first - 1, 0);
  return first + moveInLine(value, from - first, forward, windows);
}

function moveInLine(value: string, offset: number, forward: boolean, windows: boolean): number {
  let previousStart = 0;
  let punctuation = false;
  let nextEnd: number | undefined;
  for (const { segment, index, isWordLike } of partsOf(value)) {
    const space = /^\s+$/u.test(segment);
    const punct = !space && !isWordLike;
    if (!forward && index >= offset) break;
    if (!space && !(punct && punctuation)) previousStart = index;
    if (forward && nextEnd !== undefined) {
      if (!(punct && punctuation) && !(windows && space)) break;
      nextEnd = index + segment.length;
    } else if (forward && !space && index + segment.length > offset) {
      nextEnd = index + segment.length;
    }
    punctuation = punct;
  }
  return forward ? nextEnd ?? value.length : previousStart;
}

/**
 * What a click takes at an offset of a field's value: the caret, the word on
 * its right, or the paragraph with the break that ends it. With `spaces` a
 * word takes the spaces after it too, as on Windows.
 */
export function clickedText(value: string, offset: number, clickCount: number, spaces = false): { start: number; end: number } {
  if (clickCount < 2) return { start: offset, end: offset };
  if (clickCount > 2) return { start: lineStart(value, offset), end: Math.min(lineEnd(value, offset) + 1, value.length) };
  const first = lineStart(value, offset);
  const line = value.slice(first, lineEnd(value, offset));
  if (line === "") return { start: offset, end: offset };
  // A double click at the end of a line takes the break.
  if (offset === first + line.length && offset < value.length) return { start: offset, end: offset + 1 };
  let start = 0;
  let end = 0;
  let mark = false;
  for (const { segment, index, isWordLike } of partsOf(line)) {
    const space = /^\s+$/u.test(segment);
    const joins = !space && !isWordLike && mark;
    if (first + end > offset && !joins) {
      if (spaces && space) end = index + segment.length;
      break;
    }
    mark = !space && !isWordLike;
    if (!joins) start = index;
    end = index + segment.length;
  }
  return { start: first + start, end: first + end };
}
