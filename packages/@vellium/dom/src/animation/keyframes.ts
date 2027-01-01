// SPDX-License-Identifier: MIT

import { easing } from "./easing.js";

export type Composite = "replace" | "add" | "accumulate";
export type Keyframe = {
  /** A rule can put one at a place of a range of the timeline. */
  offset: number | null | { rangeName: string; offset: unknown };
  /** Null for a place that the timeline does not have. */
  computedOffset: number | null;
  easing: string;
  composite: Composite | "auto";
  /** CSS property names with their values, in the order given. */
  values: Map<string, string>;
};
/** A keyframe as the engine takes it. */
export type EngineKeyframe = { offset: number; easing: string; composite: Composite | "auto"; css: string };

const reserved = new Set(["offset", "computedOffset", "easing", "composite"]);

/** The CSS property a keyframe attribute names; undefined when it names none. */
function cssProperty(attribute: string): string | undefined {
  // Animations cannot change how an element animates.
  if (reserved.has(attribute) || /^(animation|transition)/.test(attribute)) return undefined;
  if (attribute.startsWith("--")) return attribute;
  if (attribute === "cssFloat" || attribute === "cssOffset") return attribute.slice(3).toLowerCase();
  if (!/^[a-zA-Z]+$/.test(attribute)) return undefined;
  const name = attribute.replace(/[A-Z]/g, letter => "-" + letter.toLowerCase());
  return /^(webkit|moz)-/.test(name) ? "-" + name : name;
}

/** The keyframe attribute that stands for a CSS property. */
export function attributeName(property: string): string {
  if (property.startsWith("--")) return property;
  if (property === "float" || property === "offset") return "css" + property[0].toUpperCase() + property.slice(1);
  return property.replace(/^-/, "").replace(/-([a-z])/g, (_, letter: string) => letter.toUpperCase());
}

let supports: (property: string, value: string) => boolean = () => true;
/** Lets the engine say which values parse. The others are left out of keyframes. */
export function setSupports(test: typeof supports): void { supports = test; }

function setValue(values: Map<string, string>, property: string, value: unknown): void {
  const text = String(value);
  if (property.startsWith("--") || supports(property, text)) values.set(property, text);
}

function offsetValue(value: unknown): number | null {
  if (value === undefined || value === null) return null;
  const offset = Number(value);
  if (!Number.isFinite(offset)) throw new TypeError("A keyframe offset must be a number");
  return offset;
}

export function compositeValue(value: unknown): Composite {
  if (value !== "replace" && value !== "add" && value !== "accumulate") throw new TypeError(`'${String(value)}' is not a valid composite operation`);
  return value;
}

function keyframe(source: Record<string, unknown>): Keyframe {
  const { composite = "auto", easing = "linear" } = source;
  const frame: Keyframe = {
    offset: offsetValue(source.offset), computedOffset: 0, easing: String(easing),
    composite: composite === "auto" ? composite : compositeValue(composite), values: new Map(),
  };
  for (const attribute of Object.keys(source).sort()) {
    const property = cssProperty(attribute);
    if (property === undefined) continue;
    const value = source[attribute];
    if (value !== undefined && value !== null) setValue(frame.values, property, value);
  }
  return frame;
}

function list(value: unknown): unknown[] {
  if (typeof value === "object" && value !== null && Symbol.iterator in value) return [...value as Iterable<unknown>];
  return value === undefined ? [] : [value];
}

/** The object form: one list of values for each property. */
function fromLists(source: Record<string, unknown>): Keyframe[] {
  const { composite, easing: easingList, offset } = source;
  const frames = new Map<number, Keyframe>();
  for (const attribute of Object.keys(source).sort()) {
    const property = cssProperty(attribute);
    if (property === undefined) continue;
    const values = list(source[attribute]);
    values.forEach((value, index) => {
      const at = values.length === 1 ? 1 : index / (values.length - 1);
      let frame = frames.get(at);
      if (frame === undefined) frames.set(at, frame = keyframe({}));
      setValue(frame.values, property, value);
    });
  }
  const sorted = [...frames].sort(([a], [b]) => a - b).map(([, frame]) => frame);
  const offsets = list(offset).map(offsetValue);
  const easings = list(easingList).map(value => easing(value).text);
  const composites = list(composite).map(value => value === "auto" ? value : compositeValue(value));
  sorted.forEach((frame, index) => {
    frame.offset = offsets[index] ?? null;
    if (easings.length > 0) frame.easing = easings[index % easings.length];
    if (composites.length > 0) frame.composite = composites[index % composites.length];
  });
  return sorted;
}

/** Processes a keyframes argument as Web Animations does, with computed offsets. */
export function normalizeKeyframes(input: unknown): Keyframe[] {
  if (input === undefined || input === null) return [];
  if (typeof input !== "object" && typeof input !== "function") throw new TypeError("Keyframes must be an object or an iterable");
  const frames = Symbol.iterator in input
    ? Array.from(input as Iterable<unknown>, item => {
      if (item !== undefined && item !== null && typeof item !== "object") throw new TypeError("A keyframe must be an object");
      return keyframe((item ?? {}) as Record<string, unknown>);
    })
    : fromLists(input as Record<string, unknown>);
  // A bad easing is reported once everything has been read.
  for (const frame of frames) frame.easing = easing(frame.easing).text;
  let last = 0;
  for (const { offset } of frames) {
    if (typeof offset !== "number") continue;
    if (offset < last || offset > 1) throw new TypeError("Keyframe offsets must be in order and between 0 and 1");
    last = offset;
  }
  distribute(frames);
  return frames;
}

function distribute(frames: Keyframe[]): void {
  const known = frames.map(frame => frame.offset as number | null);
  if (frames.length > 1) known[0] ??= 0;
  if (frames.length > 0) known[frames.length - 1] ??= 1;
  let from = 0;
  for (let index = 0; index < frames.length; index++) {
    const offset = known[index];
    if (offset === null) continue;
    for (let gap = from + 1; gap < index; gap++) {
      frames[gap].computedOffset = known[from]! + (offset - known[from]!) * (gap - from) / (index - from);
    }
    frames[index].computedOffset = offset;
    from = index;
  }
}

/** What KeyframeEffect.getKeyframes returns. */
export function describeKeyframes(frames: readonly Keyframe[]): Record<string, unknown>[] {
  return frames.map(({ offset, computedOffset, easing, composite, values }) => ({
    offset, computedOffset, easing, composite,
    ...Object.fromEntries([...values].map(([property, value]) => [attributeName(property), value])),
  }));
}

export function engineKeyframes(frames: readonly Keyframe[]): EngineKeyframe[] {
  return frames.map(({ computedOffset, easing, composite, values }) => ({
    offset: computedOffset!, easing, composite,
    css: [...values].map(([property, value]) => `${property}: ${value}`).join("; "),
  }));
}
