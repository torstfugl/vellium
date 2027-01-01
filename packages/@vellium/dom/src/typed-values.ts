// SPDX-License-Identifier: MIT

// The part of CSS Typed OM that scroll timelines speak: numbers with a unit.

import { DOMException } from "./events.js";

export const internalValue = Symbol("internal typed value");

/** Each unit in the first one of its kind. */
const kinds: Record<string, number>[] = [
  { px: 1, cm: 96 / 2.54, mm: 96 / 25.4, q: 96 / 101.6, in: 96, pc: 16, pt: 96 / 72 },
  { deg: 1, rad: 180 / Math.PI, grad: 0.9, turn: 360 },
  { ms: 1, s: 1000 },
  { hz: 1, khz: 1000 },
  { dppx: 1, dpi: 1 / 96, dpcm: 2.54 / 96, x: 1 },
];
const relative = [
  "number", "percent", "em", "ex", "ch", "ic", "rem", "lh", "rlh", "cap", "rcap", "rex", "rch", "ric", "vw", "vh", "vi", "vb", "vmin", "vmax",
  "svw", "svh", "svi", "svb", "svmin", "svmax", "lvw", "lvh", "lvi", "lvb", "lvmin", "lvmax", "dvw", "dvh", "dvi", "dvb", "dvmin", "dvmax",
  "cqw", "cqh", "cqi", "cqb", "cqmin", "cqmax", "fr",
];
const units = new Set([...relative, ...kinds.flatMap(kind => Object.keys(kind))]);

/** How often the second unit goes into the first one, if one turns into the other without an element. */
function ratio(from: string, to: string): number | undefined {
  if (from === to) return 1;
  const kind = kinds.find(kind => from in kind && to in kind);
  return kind && kind[from] / kind[to];
}

export class CSSStyleValue {
  constructor(key?: symbol) { if (key !== internalValue) throw new TypeError("Illegal constructor"); }
  get [Symbol.toStringTag](): string { return "CSSStyleValue"; }
}

export class CSSNumericValue extends CSSStyleValue {
  override get [Symbol.toStringTag](): string { return "CSSNumericValue"; }
}

function finite(value: unknown): number {
  const number = Number(value);
  if (!Number.isFinite(number)) throw new TypeError("The value must be a finite number");
  return number;
}

export class CSSUnitValue extends CSSNumericValue {
  #value: number;
  readonly #unit: string;
  constructor(value: number, unit: string) {
    super(internalValue);
    if (arguments.length < 2) throw new TypeError(`Failed to construct 'CSSUnitValue': 2 arguments required, but only ${arguments.length} present.`);
    this.#value = finite(value);
    this.#unit = String(unit).toLowerCase();
    if (!units.has(this.#unit)) throw new TypeError(`Failed to construct 'CSSUnitValue': Invalid unit: ${unit}`);
  }
  get value(): number { return this.#value; }
  set value(value: number) { this.#value = finite(value); }
  get unit(): string { return this.#unit; }
  to(unit: string): CSSUnitValue {
    const name = String(unit).toLowerCase();
    if (!units.has(name)) throw new DOMException(`Invalid unit for conversion: ${unit}`, "SyntaxError");
    const by = ratio(this.#unit, name);
    if (by === undefined) throw new TypeError(`Cannot convert to ${unit}`);
    return new CSSUnitValue(this.#value * by, name);
  }
  toString(): string {
    // CSS writes numbers with six digits.
    const number = String(Number(this.#value.toPrecision(6))).replace(/e([+-])(\d)$/, "e$10$2");
    return number + (this.#unit === "number" ? "" : this.#unit === "percent" ? "%" : this.#unit);
  }
  override get [Symbol.toStringTag](): string { return "CSSUnitValue"; }
}

/** The functions of the CSS namespace that make them, as `CSS.px(1)`. */
export const unitFactories = Object.fromEntries([...units].map(unit => [{ q: "Q", hz: "Hz", khz: "kHz" }[unit] ?? unit,
  (value: number) => new CSSUnitValue(value, unit)]));
