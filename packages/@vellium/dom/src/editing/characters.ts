// SPDX-License-Identifier: MIT
// The text one press of Delete or Backspace takes.

const pictograph = "\\p{Extended_Pictographic}(?:\\ufe0f|\\p{Emoji_Modifier})?";

/** Made on the first use: V8 takes a millisecond to build the sets of these properties. */
function makePatterns() {
  return {
    /**
     * What Chromium's Backspace removes whole, at the end of the text before the
     * caret. Anything else goes a code point at a time, so a combining mark goes
     * before its letter.
     */
    wholes: [
      /\r\n$/,
      // Tag sequences such as the flag of Wales.
      /\p{Extended_Pictographic}[\u{e0020}-\u{e007e}]+\u{e007f}$/u,
      /[0-9#*]️?⃣$/,
      new RegExp(`(?:${pictograph}\\u200d)*${pictograph}$`, "u"),
      /[^][︀-️\u{e0100}-\u{e01ef}᠋-᠍]$/u,
      /[^]$/u,
    ],
    flags: /\p{Regional_Indicator}+$/u,
    // Without ICU there is no segmenter, and marks still stay with their letter.
    cluster: new RegExp(`\\r\\n|\\p{Regional_Indicator}{2}|[0-9#*]\\ufe0f?\\u20e3|${pictograph}(?:\\u200d${pictograph})*` +
      "|[^][\\p{M}\\u200d\\u{e0020}-\\u{e007f}]*", "uy"),
  };
}
let made: ReturnType<typeof makePatterns> | undefined;
function patterns() { return made ??= makePatterns(); }

// Far more than any cluster, so a key press does not read a long paragraph.
const WINDOW = 128;
let segmenter: Intl.Segmenter | undefined;

/** The start of what Backspace removes before an offset. */
export function backspaceStart(text: string, offset: number): number {
  const before = text.slice(Math.max(0, offset - WINDOW), offset);
  const { flags, wholes } = patterns();
  const run = flags.exec(before);
  if (run !== null) return offset - (run[0].length % 4 === 0 ? 4 : 2);
  for (const whole of wholes) {
    const match = whole.exec(before);
    if (match !== null) return offset - match[0].length;
  }
  return offset;
}

/** The end of the grapheme cluster that starts at an offset. */
export function clusterEnd(text: string, offset: number): number {
  const after = text.slice(offset, offset + WINDOW);
  if (typeof Intl !== "undefined" && typeof Intl.Segmenter === "function") {
    const [first] = (segmenter ??= new Intl.Segmenter(undefined, { granularity: "grapheme" })).segment(after);
    return offset + (first?.segment.length ?? 0);
  }
  const { cluster } = patterns();
  cluster.lastIndex = 0;
  return offset + (cluster.exec(after)?.[0].length ?? 0);
}

/** The start of the grapheme cluster that ends at an offset. */
export function clusterStart(text: string, offset: number): number {
  let start = Math.max(0, offset - WINDOW);
  for (let end = start; end < offset; end = clusterEnd(text, end)) start = end;
  return start;
}

export function lineStart(value: string, position: number): number {
  return position === 0 ? 0 : value.lastIndexOf("\n", position - 1) + 1;
}

export function lineEnd(value: string, position: number): number {
  const next = value.indexOf("\n", position);
  return next === -1 ? value.length : next;
}
