// SPDX-License-Identifier: MIT

/** An easing function. `before` picks the side a step takes when the input sits on its edge. */
export type Easing = (progress: number, before: boolean) => number;

const keywords: Record<string, [number, number, number, number]> = {
  ease: [0.25, 0.1, 0.25, 1], "ease-in": [0.42, 0, 1, 1], "ease-out": [0, 0, 0.58, 1], "ease-in-out": [0.42, 0, 0.58, 1],
};

function bezier(x1: number, y1: number, x2: number, y2: number): Easing {
  const at = (t: number, a: number, b: number) => 3 * (1 - t) * (1 - t) * t * a + 3 * (1 - t) * t * t * b + t * t * t;
  return x => {
    // Outside the unit interval the curve continues along its end tangents.
    if (x <= 0) return x1 > 0 ? x * y1 / x1 : y1 === 0 && x2 > 0 ? x * y2 / x2 : 0;
    if (x >= 1) return 1 + (x2 < 1 ? (x - 1) * (1 - y2) / (1 - x2) : y2 === 1 && x1 < 1 ? (x - 1) * (1 - y1) / (1 - x1) : 0);
    let low = 0, high = 1;
    for (let i = 0; i < 40; i++) {
      const middle = (low + high) / 2;
      if (at(middle, x1, x2) < x) low = middle;
      else high = middle;
    }
    return at((low + high) / 2, y1, y2);
  };
}

function steps(count: number, position: string): Easing {
  const start = position === "start" || position === "jump-start" || position === "jump-both";
  const jumps = position === "jump-none" ? count - 1 : position === "jump-both" ? count + 1 : count;
  return (x, before) => {
    let step = Math.floor(x * count) + Number(start);
    if (before && Number.isInteger(x * count)) step--;
    if (x >= 0 && step < 0) step = 0;
    if (x <= 1 && step > jumps) step = jumps;
    return step / jumps;
  };
}

function linear(text: string): Easing | undefined {
  const points: { output: number; input: number | undefined }[] = [];
  for (const stop of text.split(",")) {
    const words = stop.trim().split(/\s+/);
    const inputs = words.filter(word => word.endsWith("%")).map(word => Number(word.slice(0, -1)) / 100);
    const outputs = words.filter(word => !word.endsWith("%")).map(Number);
    if (outputs.length !== 1 || inputs.length > 2 || [...inputs, ...outputs].some(Number.isNaN)) return undefined;
    points.push(...(inputs.length === 0 ? [undefined] : inputs).map(input => ({ output: outputs[0], input })));
  }
  if (points.length < 2) return undefined;
  points[0].input ??= 0;
  points.at(-1)!.input ??= 1;
  let largest = -Infinity;
  for (const point of points) if (point.input !== undefined) largest = point.input = Math.max(largest, point.input);
  for (let i = 1; i < points.length; i++) {
    if (points[i].input !== undefined) continue;
    const next = points.findIndex((point, index) => index > i && point.input !== undefined);
    const from = points[i - 1].input!;
    points[i].input = from + (points[next].input! - from) / (next - i + 1);
  }
  return x => {
    const after = points.findIndex(point => point.input! > x);
    const upper = after === -1 ? points.length - 1 : Math.max(1, after);
    const a = points[upper - 1], b = points[upper];
    return a.input === b.input ? b.output : a.output + (b.output - a.output) * (x - a.input!) / (b.input! - a.input!);
  };
}

/** Parses a CSS `<easing-function>`; undefined when it is invalid. */
export function parseEasing(text: string): Easing | undefined {
  const value = text.trim().toLowerCase();
  if (value === "linear") return x => x;
  if (Object.hasOwn(keywords, value)) return bezier(...keywords[value]);
  if (value === "step-start") return steps(1, "start");
  if (value === "step-end") return steps(1, "end");
  const [, name, body] = /^(cubic-bezier|steps|linear)\(([^()]*)\)$/.exec(value) ?? [];
  if (name === "linear") return linear(body);
  const parts = body?.split(",").map(part => part.trim()) ?? [];
  if (name === "cubic-bezier") {
    const [x1, y1, x2, y2] = parts.map(part => part === "" ? NaN : Number(part));
    return parts.length === 4 && [x1, y1, x2, y2].every(Number.isFinite) && Math.min(x1, x2) >= 0 && Math.max(x1, x2) <= 1
      ? bezier(x1, y1, x2, y2) : undefined;
  }
  if (name === "steps") {
    const [count, position = "end"] = parts;
    const valid = /^\+?\d+$/.test(count) && Number(count) >= (position === "jump-none" ? 2 : 1) && parts.length <= 2;
    return valid && /^(start|end|jump-(start|end|none|both))$/.test(position) ? steps(Number(count), position) : undefined;
  }
  return undefined;
}

/** CSS serializes the step keywords as functions and leaves out the default position. */
function serialize(text: string): string {
  if (text === "step-start") return "steps(1, start)";
  if (text === "step-end") return "steps(1)";
  const [, count, position] = /^steps\(\s*\+?(\d+)\s*(?:,\s*([\w-]+)\s*)?\)$/.exec(text) ?? [];
  if (count === undefined) return text;
  const start = position === "jump-start" ? "start" : position;
  return start === undefined || start === "end" || start === "jump-end" ? `steps(${count})` : `steps(${count}, ${start})`;
}

export function easing(value: unknown): { text: string; run: Easing } {
  const text = String(value).trim(), run = parseEasing(text);
  if (run === undefined) throw new TypeError(`'${text}' is not a valid value for easing`);
  return { text: serialize(text.toLowerCase()), run };
}
