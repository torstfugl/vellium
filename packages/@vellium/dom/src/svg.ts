// SPDX-License-Identifier: MIT
// The values that SVG elements have as objects: lengths, view boxes, strings
// and lists of transforms, and the matrices that take their coordinates to
// those around them. Nothing animates them, so `animVal` is `baseVal`.

import { DOMException } from "./events.js";
import { DOMMatrix, DOMRect } from "./geometry.js";
import { webInterfaces } from "./interfaces.js";
import { identity4, multiply, rotationAbout, scaling, skewing, translation, type Matrix4 } from "./matrix.js";

/** What an element of an SVG gives to read its values by. */
export type SVGSource = {
  attribute(name: string): string | null;
  write(name: string, value: string): void;
  /** A computed length in pixels, or NaN. */
  computed(property: string): number;
  /** The size that percentages of the element are of. */
  viewport(): { width: number; height: number };
};

const token = Symbol("SVG value constructor");
function check(given: unknown): void { if (given !== token) throw new TypeError("Illegal constructor"); }

const unitTypes: Record<string, number> = { "": 1, "%": 2, em: 3, ex: 4, px: 5, cm: 6, mm: 7, in: 8, pt: 9, pc: 10 };
const pixels: Record<string, number> = { "": 1, px: 1, cm: 96 / 2.54, mm: 96 / 25.4, in: 96, pt: 96 / 72, pc: 16 };
const lengthText = /^[\t\n\f\r ]*([+-]?(?:\d+\.?\d*|\.\d+)(?:e[+-]?\d+)?)(%|[a-z]*)[\t\n\f\r ]*$/i;

export class SVGLength {
  static readonly SVG_LENGTHTYPE_UNKNOWN = 0;
  static readonly SVG_LENGTHTYPE_NUMBER = 1;
  static readonly SVG_LENGTHTYPE_PERCENTAGE = 2;
  static readonly SVG_LENGTHTYPE_EMS = 3;
  static readonly SVG_LENGTHTYPE_EXS = 4;
  static readonly SVG_LENGTHTYPE_PX = 5;
  static readonly SVG_LENGTHTYPE_CM = 6;
  static readonly SVG_LENGTHTYPE_MM = 7;
  static readonly SVG_LENGTHTYPE_IN = 8;
  static readonly SVG_LENGTHTYPE_PT = 9;
  static readonly SVG_LENGTHTYPE_PC = 10;
  #source: SVGSource;
  #name: string;
  #fallback: string;
  constructor(given: symbol, source: SVGSource, name: string, fallback: string) {
    check(given);
    this.#source = source;
    this.#name = name;
    this.#fallback = fallback;
  }
  #read(): [number, string] {
    const match = this.#source.attribute(this.#name)?.match(lengthText);
    const [, number, unit] = match && Object.hasOwn(unitTypes, match[2].toLowerCase()) ? match : this.#fallback.match(lengthText)!;
    return [Number(number), unit.toLowerCase()];
  }
  /** The pixels of one unit. */
  #scale(unit: string): number {
    if (unit in pixels) return pixels[unit];
    if (unit !== "%") return this.#source.computed("font-size") / (unit === "em" ? 1 : 2);
    const { width, height } = this.#source.viewport();
    return (this.#name === "x" || this.#name === "width" ? width : height) / 100;
  }
  get unitType(): number { return unitTypes[this.#read()[1]]; }
  get value(): number {
    const [number, unit] = this.#read();
    return number * this.#scale(unit);
  }
  set value(value: number) {
    const [, unit] = this.#read(), scale = this.#scale(unit);
    this.valueInSpecifiedUnits = scale === 0 ? 0 : Number(value) / scale;
  }
  get valueInSpecifiedUnits(): number { return this.#read()[0]; }
  set valueInSpecifiedUnits(value: number) { this.#source.write(this.#name, `${Number(value)}${this.#read()[1]}`); }
  get valueAsString(): string { return this.#read().join(""); }
  set valueAsString(value: string) { this.#source.write(this.#name, String(value)); }
}

/** An interface whose `baseVal` and `animVal` are the same. */
export class SVGAnimatedLength {
  #value: SVGLength;
  constructor(given: symbol, value: SVGLength) {
    check(given);
    this.#value = value;
  }
  get baseVal(): SVGLength { return this.#value; }
  get animVal(): SVGLength { return this.#value; }
}

export class SVGAnimatedRect {
  #source: SVGSource;
  constructor(given: symbol, source: SVGSource) {
    check(given);
    this.#source = source;
  }
  get baseVal(): DOMRect { return new DOMRect(...viewBox(this.#source) ?? []); }
  get animVal(): DOMRect { return this.baseVal; }
}

export class SVGAnimatedString {
  #source: SVGSource;
  #name: string;
  constructor(given: symbol, source: SVGSource, name: string) {
    check(given);
    this.#source = source;
    this.#name = name;
  }
  get baseVal(): string { return this.#source.attribute(this.#name) ?? ""; }
  set baseVal(value: string) { this.#source.write(this.#name, String(value)); }
  get animVal(): string { return this.baseVal; }
}

const transformTypes: Record<string, number> = { matrix: 1, translate: 2, scale: 3, rotate: 4, skewX: 5, skewY: 6 };
type Transform = { type: number; angle: number; matrix: Matrix4 };

export class SVGTransform {
  static readonly SVG_TRANSFORM_UNKNOWN = 0;
  static readonly SVG_TRANSFORM_MATRIX = 1;
  static readonly SVG_TRANSFORM_TRANSLATE = 2;
  static readonly SVG_TRANSFORM_SCALE = 3;
  static readonly SVG_TRANSFORM_ROTATE = 4;
  static readonly SVG_TRANSFORM_SKEWX = 5;
  static readonly SVG_TRANSFORM_SKEWY = 6;
  #transform: Transform;
  constructor(given: symbol, transform: Transform) {
    check(given);
    this.#transform = transform;
  }
  get type(): number { return this.#transform.type; }
  get angle(): number { return this.#transform.angle; }
  get matrix(): DOMMatrix { return flat(this.#transform.matrix); }
}

export class SVGTransformList {
  #source: SVGSource;
  constructor(given: symbol, source: SVGSource) {
    check(given);
    this.#source = source;
  }
  get numberOfItems(): number { return transforms(this.#source).length; }
  get length(): number { return this.numberOfItems; }
  getItem(index: number): SVGTransform {
    const transform = transforms(this.#source)[index >>> 0];
    if (transform === undefined) throw new DOMException(`The index provided (${index}) is out of bounds.`, "IndexSizeError");
    return new SVGTransform(token, transform);
  }
  /** The list as one matrix, or null for an empty one. The attribute keeps its text, as in Chromium. */
  consolidate(): SVGTransform | null {
    const list = transforms(this.#source);
    if (list.length === 0) return null;
    const matrix = list.reduce<Matrix4>((all, each) => multiply(all, each.matrix), identity4);
    return new SVGTransform(token, { type: 1, angle: 0, matrix });
  }
}

export class SVGAnimatedTransformList {
  #value: SVGTransformList;
  constructor(given: symbol, value: SVGTransformList) {
    check(given);
    this.#value = value;
  }
  get baseVal(): SVGTransformList { return this.#value; }
  get animVal(): SVGTransformList { return this.#value; }
}

export const svgLength = (source: SVGSource, name: string, fallback: string) =>
  new SVGAnimatedLength(token, new SVGLength(token, source, name, fallback));
export const svgRect = (source: SVGSource) => new SVGAnimatedRect(token, source);
export const svgString = (source: SVGSource, name: string) => new SVGAnimatedString(token, source, name);
export const svgTransforms = (source: SVGSource) => new SVGAnimatedTransformList(token, new SVGTransformList(token, source));

const flat = (m: Matrix4) => new DOMMatrix([m[0], m[1], m[4], m[5], m[12], m[13]]);

const numberText = /[+-]?(?:\d+\.?\d*|\.\d+)(?:e[+-]?\d+)?/iy;

/** Numbers between white space and at most one comma each, or null. */
function numbers(text: string): number[] | null {
  const found: number[] = [];
  text = text.trim();
  for (let at = 0; at < text.length;) {
    numberText.lastIndex = at;
    const match = numberText.exec(text);
    if (match === null) return null;
    found.push(Number(match[0]));
    at = numberText.lastIndex;
    at += /^[\t\n\f\r ]*,?[\t\n\f\r ]*/.exec(text.slice(at))![0].length;
  }
  return found;
}

/** The transforms of a `transform` attribute. A mistake makes it none. */
function transforms(source: SVGSource): Transform[] {
  const text = source.attribute("transform") ?? "";
  const found: Transform[] = [];
  const each = /[\t\n\f\r ,]*(matrix|translate|scale|rotate|skewX|skewY)[\t\n\f\r ]*\(([^()]*)\)/y;
  while (each.lastIndex < text.length) {
    const from = each.lastIndex;
    const match = each.exec(text);
    if (match === null) return text.slice(from).trim() === "" ? found : [];
    const [, name, inner] = match, values = numbers(inner);
    const matrix = values && transformMatrix(name, values);
    if (!values || !matrix) return [];
    found.push({ type: transformTypes[name], angle: name === "rotate" || name.startsWith("skew") ? values[0] : 0, matrix });
  }
  return found;
}

function transformMatrix(name: string, values: number[]): Matrix4 | null {
  const [a, b, c, d, e, f] = values;
  const count = values.length;
  if (name === "matrix") return count === 6 ? [a, b, 0, 0, c, d, 0, 0, 0, 0, 1, 0, e, f, 0, 1] : null;
  if (name === "rotate" && count === 3) {
    return multiply(multiply(translation(b, c, 0), rotationAbout(0, 0, 1, a)), translation(-b, -c, 0));
  }
  if (count !== 1 && !(count === 2 && (name === "translate" || name === "scale"))) return null;
  switch (name) {
    case "translate": return translation(a, b ?? 0, 0);
    case "scale": return scaling(a, b ?? a, 1);
    case "rotate": return rotationAbout(0, 0, 1, a);
    default: return name === "skewX" ? skewing(a, 0) : skewing(0, a);
  }
}

export const ownTransform = (source: SVGSource): Matrix4 =>
  transforms(source).reduce<Matrix4>((all, { matrix }) => multiply(all, matrix), identity4);

function viewBox(source: SVGSource): [number, number, number, number] | null {
  const box = numbers(source.attribute("viewBox") ?? "");
  return box?.length === 4 && box[2] >= 0 && box[3] >= 0 ? box as [number, number, number, number] : null;
}

/** What takes the coordinates in an `<svg>` of this size to its corner. */
export function viewBoxTransform(source: SVGSource, width: number, height: number): Matrix4 {
  const box = viewBox(source);
  if (box === null || box[2] === 0 || box[3] === 0) return identity4;
  let scaleX = width / box[2], scaleY = height / box[3];
  const [align = "xMidYMid", fit] = (source.attribute("preserveAspectRatio") ?? "").trim().split(/[\t\n\f\r ]+/).filter(Boolean);
  if (align === "none") return multiply(scaling(scaleX, scaleY, 1), translation(-box[0], -box[1], 0));
  scaleX = scaleY = fit === "slice" ? Math.max(scaleX, scaleY) : Math.min(scaleX, scaleY);
  const [, x, y] = /^x(Min|Mid|Max)Y(Min|Mid|Max)$/.exec(align) ?? ["", "Mid", "Mid"];
  const part = { Min: 0, Mid: 0.5, Max: 1 } as Record<string, number>;
  const place = translation((width - box[2] * scaleX) * part[x], (height - box[3] * scaleY) * part[y], 0);
  return multiply(multiply(place, scaling(scaleX, scaleY, 1)), translation(-box[0], -box[1], 0));
}

/** The matrix of a list of them, from the outermost in. */
export const svgMatrix = (matrices: readonly Matrix4[]): DOMMatrix => flat(matrices.reduce(multiply, identity4));

export const svgInterfaces = {
  SVGLength, SVGAnimatedLength, SVGAnimatedRect, SVGAnimatedString, SVGTransform, SVGTransformList, SVGAnimatedTransformList,
};
webInterfaces(...Object.values(svgInterfaces));
for (const type of [SVGLength, SVGTransform]) {
  for (const [name, value] of Object.entries(type)) {
    for (const target of [type, type.prototype]) Object.defineProperty(target, name, { value, enumerable: true });
  }
}
