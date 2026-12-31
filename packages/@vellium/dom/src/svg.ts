// SPDX-License-Identifier: MIT
// The values that SVG elements have as objects: lengths, numbers, view boxes,
// strings, keywords and lists of them, and the matrices that take their
// coordinates to those around them. Nothing animates them, so `animVal` is `baseVal`.

import { DOMException } from "./events.js";
import { indexed } from "./collections.js";
import { DOMMatrix, DOMPoint, DOMRect } from "./geometry.js";
import { constants, webInterfaces } from "./interfaces.js";
import { identity4, multiply, rotationAbout, scaling, skewing, translation, type Matrix4 } from "./matrix.js";

/** What an element of an SVG gives to read its values by. */
export type SVGSource = {
  attribute(name: string, namespace?: string): string | null;
  write(name: string, value: string): void;
  /** A computed length in pixels, or NaN. */
  computed(property: string): number;
  /** The size that percentages of the element are of. */
  viewport(): { width: number; height: number };
};

/**
 * What a value that can stand on its own or in a list is written as. In a list
 * a change of it writes the attribute.
 */
type Slot = { text: string; changed?: () => void };
const slots = new WeakMap<object, Slot>();

/** The source of a value in a slot, with what lengths need from the element it is for. */
const slotSource = (slot: Slot, source: SVGSource): SVGSource => ({
  ...source,
  attribute: () => slot.text,
  write(_, value) {
    slot.text = value;
    slot.changed?.();
  },
});

const token = Symbol("SVG value constructor");
function check(given: unknown): void { if (given !== token) throw new TypeError("Illegal constructor"); }

const unitTypes: Record<string, number> = { "": 1, "%": 2, em: 3, ex: 4, px: 5, cm: 6, mm: 7, in: 8, pt: 9, pc: 10 };
const pixels: Record<string, number> = { "": 1, px: 1, cm: 96 / 2.54, mm: 96 / 25.4, in: 96, pt: 96 / 72, pc: 16 };
const horizontal = new Set(["x", "dx", "width", "cx", "rx", "x1", "x2", "fx", "refX", "markerWidth", "textLength"]);
const vertical = new Set(["y", "dy", "height", "cy", "ry", "y1", "y2", "fy", "refY", "markerHeight"]);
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
    if (horizontal.has(this.#name)) return width / 100;
    return (vertical.has(this.#name) ? height : Math.hypot(width, height) / Math.SQRT2) / 100;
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
  set valueAsString(value: string) {
    const match = String(value).match(lengthText);
    if (!match || !Object.hasOwn(unitTypes, match[2].toLowerCase())) {
      throw new DOMException(`Failed to set the 'valueAsString' property on 'SVGLength': The value provided ('${value}') is invalid.`, "SyntaxError");
    }
    this.#source.write(this.#name, String(value));
  }
  newValueSpecifiedUnits(unitType: number, value: number): void {
    this.#source.write(this.#name, `${Number(value)}${lengthUnit(unitType)}`);
  }
  convertToSpecifiedUnits(unitType: number): void {
    const unit = lengthUnit(unitType), scale = this.#scale(unit);
    this.#source.write(this.#name, `${scale === 0 ? 0 : this.value / scale}${unit}`);
  }
}

function lengthUnit(type: number): string {
  const unit = Object.keys(unitTypes).find(unit => unitTypes[unit] === Number(type));
  if (unit === undefined) throw new DOMException(`Cannot set value with unknown or invalid units (${type}).`, "NotSupportedError");
  return unit;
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
type Transform = { type: number; angle: number; matrix: Matrix4; text: string };

export class SVGTransform {
  static readonly SVG_TRANSFORM_UNKNOWN = 0;
  static readonly SVG_TRANSFORM_MATRIX = 1;
  static readonly SVG_TRANSFORM_TRANSLATE = 2;
  static readonly SVG_TRANSFORM_SCALE = 3;
  static readonly SVG_TRANSFORM_ROTATE = 4;
  static readonly SVG_TRANSFORM_SKEWX = 5;
  static readonly SVG_TRANSFORM_SKEWY = 6;
  #slot: Slot;
  constructor(given: symbol, slot: Slot) {
    check(given);
    this.#slot = slot;
    slots.set(this, slot);
  }
  #set(name: string, ...values: unknown[]): void {
    this.#slot.text = `${name}(${values.map(Number).join(" ")})`;
    this.#slot.changed?.();
  }
  #read(): Transform { return parseTransforms(this.#slot.text)[0]; }
  get type(): number { return this.#read().type; }
  get angle(): number { return this.#read().angle; }
  get matrix(): DOMMatrix { return flat(this.#read().matrix); }
  setMatrix({ a = 1, b = 0, c = 0, d = 1, e = 0, f = 0 }: DOMMatrix): void { this.#set("matrix", a, b, c, d, e, f); }
  setTranslate(x: number, y: number): void { this.#set("translate", x, y); }
  setScale(x: number, y: number): void { this.#set("scale", x, y); }
  setRotate(angle: number, x: number, y: number): void {
    if (Number(x) === 0 && Number(y) === 0) this.#set("rotate", angle);
    else this.#set("rotate", angle, x, y);
  }
  setSkewX(angle: number): void { this.#set("skewX", angle); }
  setSkewY(angle: number): void { this.#set("skewY", angle); }
}

export class SVGNumber {
  #slot: Slot;
  constructor(given: symbol, slot: Slot) {
    check(given);
    this.#slot = slot;
    slots.set(this, slot);
  }
  get value(): number { return Number(this.#slot.text); }
  set value(value: number) {
    this.#slot.text = String(Number(value));
    this.#slot.changed?.();
  }
}

/** A point of a shape. Its name on windows is that of any DOMPoint. */
class LivePoint extends DOMPoint {
  #slot: Slot;
  constructor(slot: Slot) {
    const [x, y] = slot.text.split(" ").map(Number);
    super(x, y);
    this.#slot = slot;
    slots.set(this, slot);
  }
  #written(): void {
    this.#slot.text = `${this.x} ${this.y}`;
    this.#slot.changed?.();
  }
  override get x(): number { return super.x; }
  override set x(value: number) {
    super.x = value;
    this.#written();
  }
  override get y(): number { return super.y; }
  override set y(value: number) {
    super.y = value;
    this.#written();
  }
}

type Kind<T extends object> = {
  type: Function;
  /** What each item of an attribute says, or null where it has a mistake. */
  parse(text: string): string[];
  make(slot: Slot, source: SVGSource, name: string): T;
};
type ListState<T extends object> = { kind: Kind<T>; source: SVGSource; name: string; text: string | null; items: T[] };
const lists = new WeakMap<object, ListState<object>>();

function itemsOf<T extends object>(list: SVGList<T>): T[] {
  const state = lists.get(list) as ListState<T>;
  const text = state.source.attribute(state.name) ?? "";
  if (text !== state.text) {
    for (const item of state.items) slots.get(item)!.changed = undefined;
    state.text = text;
    state.items = state.kind.parse(text).map(text => place(state, state.kind.make({ text }, state.source, state.name)));
  }
  return state.items;
}
function place<T extends object>(state: ListState<T>, item: T): T {
  slots.get(item)!.changed = () => {
    // Another value of the attribute has taken the place of the items.
    if ((state.source.attribute(state.name) ?? "") === state.text) writeList(state);
  };
  return item;
}
function writeList<T extends object>(state: ListState<T>): void {
  state.text = state.items.map(item => slots.get(item)!.text).join(" ");
  state.source.write(state.name, state.text);
}

// A list is a proxy, which has no private members, so what its methods share stands here.
function indexIn<T extends object>(list: SVGList<T>, index: number, method: string): number {
  const count = itemsOf(list).length;
  index = Number(index) >>> 0;
  if (index < count) return index;
  throw new DOMException(`Failed to execute '${method}' on '${list.constructor.name}': The index provided (${index}) is greater than or equal to the maximum bound (${count}).`, "IndexSizeError");
}
/** The item itself, or a copy when a list has it already. */
function taken<T extends object>(list: SVGList<T>, item: T, method: string): T {
  const state = lists.get(list) as ListState<T>;
  if (!(item instanceof state.kind.type)) {
    throw new TypeError(`Failed to execute '${method}' on '${list.constructor.name}': parameter 1 is not of type '${state.kind.type.name}'.`);
  }
  const slot = slots.get(item);
  if (slot !== undefined && slot.changed === undefined) return place(state, item);
  const text = slot?.text ?? `${(item as DOMPoint).x} ${(item as DOMPoint).y}`;
  return place(state, state.kind.make({ text }, state.source, state.name));
}
function splice<T extends object>(list: SVGList<T>, at: number, remove: number, ...added: T[]): T[] {
  const removed = itemsOf(list).splice(at, remove, ...added);
  for (const item of removed) slots.get(item)!.changed = undefined;
  writeList(lists.get(list)!);
  return removed;
}

/** What the lists of all kinds of values do. */
abstract class SVGList<T extends object> {
  constructor(given: symbol, source: SVGSource, name: string, kind: Kind<T>) {
    check(given);
    const proxy: this = indexed(this, (): T[] => itemsOf(proxy));
    const state = { kind, source, name, text: null, items: [] };
    lists.set(proxy, state);
    lists.set(this, state);
    return proxy;
  }
  get numberOfItems(): number { return itemsOf(this).length; }
  get length(): number { return itemsOf(this).length; }
  clear(): void { splice(this, 0, Infinity); }
  initialize(item: T): T {
    item = taken(this, item, "initialize");
    splice(this, 0, Infinity, item);
    return item;
  }
  getItem(index: number): T { return itemsOf(this)[indexIn(this, index, "getItem")]; }
  insertItemBefore(item: T, index: number): T {
    item = taken(this, item, "insertItemBefore");
    splice(this, Math.min(Number(index) >>> 0, itemsOf(this).length), 0, item);
    return item;
  }
  replaceItem(item: T, index: number): T {
    index = indexIn(this, index, "replaceItem");
    item = taken(this, item, "replaceItem");
    splice(this, index, 1, item);
    return item;
  }
  removeItem(index: number): T { return splice(this, indexIn(this, index, "removeItem"), 1)[0]; }
  appendItem(item: T): T {
    item = taken(this, item, "appendItem");
    splice(this, itemsOf(this).length, 0, item);
    return item;
  }
}

// Each list has the members itself, as in browsers. The one they come from is on no window.
function listInterface<T extends object>(type: abstract new (...args: never[]) => SVGList<T>): void {
  for (const [name, member] of Object.entries(Object.getOwnPropertyDescriptors(SVGList.prototype))) {
    if (name !== "constructor") Object.defineProperty(type.prototype, name, member);
  }
  Object.defineProperty(type.prototype, Symbol.iterator, { value: Array.prototype[Symbol.iterator], writable: true, configurable: true });
  Object.setPrototypeOf(type.prototype, Object.prototype);
}

const parts = (text: string) => text.split(/[\t\n\f\r ]+|[\t\n\f\r ]*,[\t\n\f\r ]*/).filter(Boolean);
function parseLengths(text: string): string[] {
  const found = parts(text);
  return found.every(part => { const match = part.match(lengthText); return match && Object.hasOwn(unitTypes, match[2].toLowerCase()); }) ? found : [];
}
function parsePoints(text: string): string[] {
  const values = numbers(text) ?? [], found = [];
  for (let at = 0; at + 1 < values.length; at += 2) found.push(`${values[at]} ${values[at + 1]}`);
  return found;
}

const lengthKind: Kind<SVGLength> = { type: SVGLength, parse: parseLengths, make: (slot, source, name) => freeLength(slot, source, name) };
const numberKind: Kind<SVGNumber> = { type: SVGNumber, parse: text => (numbers(text) ?? []).map(String), make: slot => new SVGNumber(token, slot) };
const pointKind: Kind<DOMPoint> = { type: DOMPoint, parse: parsePoints, make: slot => new LivePoint(slot) };
const transformKind: Kind<SVGTransform> = {
  type: SVGTransform, parse: text => parseTransforms(text).map(({ text }) => text), make: slot => new SVGTransform(token, slot),
};

export class SVGLengthList extends SVGList<SVGLength> {}
export class SVGNumberList extends SVGList<SVGNumber> {}
export class SVGPointList extends SVGList<DOMPoint> {}
export class SVGTransformList extends SVGList<SVGTransform> {
  createSVGTransformFromMatrix(matrix: DOMMatrix): SVGTransform { return freeTransform(matrix); }
  /** The list as one matrix, or null for an empty one. The attribute keeps its text, as in Chromium. */
  consolidate(): SVGTransform | null {
    const items = itemsOf(this);
    if (items.length === 0) return null;
    const { source } = lists.get(this)!;
    return freeTransform(flat(ownTransform(source)));
  }
}
for (const type of [SVGLengthList, SVGNumberList, SVGPointList, SVGTransformList]) listInterface(type as never);

function freeLength(slot: Slot, source: SVGSource, name = ""): SVGLength {
  const length = new SVGLength(token, slotSource(slot, source), name, "0");
  slots.set(length, slot);
  return length;
}
export function freeTransform(matrix?: DOMMatrix): SVGTransform {
  const transform = new SVGTransform(token, { text: "matrix(1 0 0 1 0 0)" });
  if (matrix !== undefined) transform.setMatrix(matrix);
  return transform;
}

/** Values that no attribute has, which `<svg>` makes for lists. */
export const svgFree = {
  length: (source: SVGSource) => freeLength({ text: "0" }, source),
  number: () => new SVGNumber(token, { text: "0" }),
  point: (x = 0, y = 0): DOMPoint => new LivePoint({ text: `${x} ${y}` }),
  angle: () => new SVGAngle(token, { text: "0" }),
  transform: freeTransform,
};

const angleText = /^[\t\n\f\r ]*([+-]?(?:\d+\.?\d*|\.\d+)(?:e[+-]?\d+)?)(deg|rad|grad|turn)?[\t\n\f\r ]*$/i;
/** The degrees in one unit, by the unit's number. A turn has none. */
const angleUnits: Record<string, [type: number, degrees: number]> = { "": [1, 1], deg: [2, 1], rad: [3, 180 / Math.PI], grad: [4, 0.9], turn: [0, 360] };

export class SVGAngle {
  static readonly SVG_ANGLETYPE_UNKNOWN = 0;
  static readonly SVG_ANGLETYPE_UNSPECIFIED = 1;
  static readonly SVG_ANGLETYPE_DEG = 2;
  static readonly SVG_ANGLETYPE_RAD = 3;
  static readonly SVG_ANGLETYPE_GRAD = 4;
  #slot: Slot;
  constructor(given: symbol, slot: Slot) {
    check(given);
    this.#slot = slot;
    slots.set(this, slot);
  }
  #read(): [number, string] {
    const match = this.#slot.text.match(angleText);
    return match ? [Number(match[1]), (match[2] ?? "").toLowerCase()] : [0, ""];
  }
  #write(text: string): void {
    this.#slot.text = text;
    this.#slot.changed?.();
  }
  get unitType(): number { return angleUnits[this.#read()[1]][0]; }
  get value(): number {
    const [number, unit] = this.#read();
    return number * angleUnits[unit][1];
  }
  set value(value: number) {
    const [, unit] = this.#read();
    this.#write(`${Number(value) / angleUnits[unit][1]}${unit}`);
  }
  get valueInSpecifiedUnits(): number { return this.#read()[0]; }
  set valueInSpecifiedUnits(value: number) { this.#write(`${Number(value)}${this.#read()[1]}`); }
  get valueAsString(): string { return this.#read().join(""); }
  set valueAsString(value: string) {
    if (!angleText.test(String(value))) {
      throw new DOMException(`Failed to set the 'valueAsString' property on 'SVGAngle': The value provided ('${value}') is invalid.`, "SyntaxError");
    }
    this.#write(String(value));
  }
  newValueSpecifiedUnits(unitType: number, value: number): void { this.#write(`${Number(value)}${angleUnit(unitType)}`); }
  convertToSpecifiedUnits(unitType: number): void {
    const unit = angleUnit(unitType);
    this.#write(`${this.value / angleUnits[unit][1]}${unit}`);
  }
}
function angleUnit(type: number): string {
  const unit = Object.keys(angleUnits).find(unit => angleUnits[unit][0] === Number(type));
  if (unit === undefined || unit === "turn") throw new DOMException(`Cannot set value with unknown or invalid units (${type}).`, "NotSupportedError");
  return unit;
}

const aligns = ["none", ...["YMin", "YMid", "YMax"].flatMap(y => ["xMin", "xMid", "xMax"].map(x => x + y))];
export class SVGPreserveAspectRatio {
  static readonly SVG_PRESERVEASPECTRATIO_UNKNOWN = 0;
  static readonly SVG_PRESERVEASPECTRATIO_NONE = 1;
  static readonly SVG_PRESERVEASPECTRATIO_XMINYMIN = 2;
  static readonly SVG_PRESERVEASPECTRATIO_XMIDYMIN = 3;
  static readonly SVG_PRESERVEASPECTRATIO_XMAXYMIN = 4;
  static readonly SVG_PRESERVEASPECTRATIO_XMINYMID = 5;
  static readonly SVG_PRESERVEASPECTRATIO_XMIDYMID = 6;
  static readonly SVG_PRESERVEASPECTRATIO_XMAXYMID = 7;
  static readonly SVG_PRESERVEASPECTRATIO_XMINYMAX = 8;
  static readonly SVG_PRESERVEASPECTRATIO_XMIDYMAX = 9;
  static readonly SVG_PRESERVEASPECTRATIO_XMAXYMAX = 10;
  static readonly SVG_MEETORSLICE_UNKNOWN = 0;
  static readonly SVG_MEETORSLICE_MEET = 1;
  static readonly SVG_MEETORSLICE_SLICE = 2;
  #source: SVGSource;
  constructor(given: symbol, source: SVGSource) {
    check(given);
    this.#source = source;
  }
  #read(): [align: number, fit: number] {
    const [align, fit = "meet", ...more] = (this.#source.attribute("preserveAspectRatio") ?? "").trim().split(/[\t\n\f\r ]+/);
    const found = aligns.indexOf(align);
    return found < 0 || !["meet", "slice"].includes(fit) || more.length !== 0 ? [6, 1] : [found + 1, fit === "slice" ? 2 : 1];
  }
  #write(align: number, fit: number, most: number, value: number, name: string): void {
    if (!(value >= 1 && value <= most)) throw new DOMException(`Failed to set the '${name}' property on 'SVGPreserveAspectRatio': The ${name === "align" ? "alignment" : "meetOrSlice"} provided is invalid.`, "NotSupportedError");
    this.#source.write("preserveAspectRatio", `${aligns[align - 1]}${align === 1 ? "" : fit === 2 ? " slice" : " meet"}`);
  }
  get align(): number { return this.#read()[0]; }
  set align(value: number) { this.#write(value = Number(value), this.meetOrSlice, 10, value, "align"); }
  get meetOrSlice(): number { return this.#read()[1]; }
  set meetOrSlice(value: number) { this.#write(this.align, value = Number(value), 2, value, "meetOrSlice"); }
}

/** The numbers of keywords. */
export type Keywords = Readonly<Record<string, number>>;
export class SVGAnimatedEnumeration {
  #source: SVGSource;
  #name: string;
  #keywords: Keywords;
  #fallback: number;
  constructor(given: symbol, source: SVGSource, name: string, keywords: Keywords, fallback: number) {
    check(given);
    this.#source = source;
    this.#name = name;
    this.#keywords = keywords;
    this.#fallback = fallback;
  }
  get baseVal(): number {
    const text = this.#source.attribute(this.#name);
    return text !== null && Object.hasOwn(this.#keywords, text) ? this.#keywords[text] : this.#fallback;
  }
  set baseVal(value: number) {
    const keyword = Object.keys(this.#keywords).find(keyword => this.#keywords[keyword] === Number(value));
    if (keyword === undefined) {
      throw new TypeError(`Failed to set the 'baseVal' property on 'SVGAnimatedEnumeration': The enumeration value provided (${value}) is ${Number(value) === 0 ? "0, which is not settable" : "larger than the largest allowed value"}.`);
    }
    this.#source.write(this.#name, keyword);
  }
  get animVal(): number { return this.baseVal; }
}

/** One of the numbers of an attribute, of which some have two. */
export class SVGAnimatedNumber {
  #source: SVGSource;
  #name: string;
  #fallback: number;
  #place: number | undefined;
  constructor(given: symbol, source: SVGSource, name: string, fallback: number, place?: number) {
    check(given);
    this.#source = source;
    this.#name = name;
    this.#fallback = fallback;
    this.#place = place;
  }
  #read(): number[] {
    const text = this.#source.attribute(this.#name)?.trim() ?? "";
    // Only the place of a color in a gradient can be in percent.
    if (this.#name === "offset" && text.endsWith("%")) return [Number(text.slice(0, -1)) / 100];
    const values = numbers(text) ?? [];
    return values.length === 1 || this.#place !== undefined && values.length === 2 ? values : [];
  }
  get baseVal(): number {
    const values = this.#read();
    return values[this.#place ?? 0] ?? values[0] ?? this.#fallback;
  }
  set baseVal(value: number) {
    value = Number(value);
    if (this.#place === undefined) this.#source.write(this.#name, String(value));
    else {
      const [first = this.#fallback, second = first] = this.#read();
      this.#source.write(this.#name, (this.#place === 0 ? [value, second] : [first, value]).join(" "));
    }
  }
  get animVal(): number { return this.baseVal; }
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
export class SVGAnimatedLengthList {
  #value: SVGLengthList;
  constructor(given: symbol, value: SVGLengthList) {
    check(given);
    this.#value = value;
  }
  get baseVal(): SVGLengthList { return this.#value; }
  get animVal(): SVGLengthList { return this.#value; }
}
export class SVGAnimatedNumberList {
  #value: SVGNumberList;
  constructor(given: symbol, value: SVGNumberList) {
    check(given);
    this.#value = value;
  }
  get baseVal(): SVGNumberList { return this.#value; }
  get animVal(): SVGNumberList { return this.#value; }
}
export class SVGAnimatedAngle {
  #value: SVGAngle;
  constructor(given: symbol, value: SVGAngle) {
    check(given);
    this.#value = value;
  }
  get baseVal(): SVGAngle { return this.#value; }
  get animVal(): SVGAngle { return this.#value; }
}
export class SVGAnimatedPreserveAspectRatio {
  #value: SVGPreserveAspectRatio;
  constructor(given: symbol, value: SVGPreserveAspectRatio) {
    check(given);
    this.#value = value;
  }
  get baseVal(): SVGPreserveAspectRatio { return this.#value; }
  get animVal(): SVGPreserveAspectRatio { return this.#value; }
}

export class SVGUnitTypes {
  static readonly SVG_UNIT_TYPE_UNKNOWN = 0;
  static readonly SVG_UNIT_TYPE_USERSPACEONUSE = 1;
  static readonly SVG_UNIT_TYPE_OBJECTBOUNDINGBOX = 2;
  constructor(given: symbol) { check(given); }
}

/** The angle of a marker, which its attribute can also have keywords in place of. */
function markerAngle(source: SVGSource): SVGAngle {
  const slot: Slot = {
    get text() {
      const text = source.attribute("orient") ?? "";
      return angleText.test(text) ? text : "0";
    },
    set text(value) { source.write("orient", value); },
  };
  return new SVGAngle(token, slot);
}

export const svgLength = (source: SVGSource, name: string, fallback: string) =>
  new SVGAnimatedLength(token, new SVGLength(token, source, name, fallback));
export const svgRect = (source: SVGSource) => new SVGAnimatedRect(token, source);
export const svgString = (source: SVGSource, name: string) => new SVGAnimatedString(token, source, name);
export const svgTransforms = (source: SVGSource, name = "transform") =>
  new SVGAnimatedTransformList(token, new SVGTransformList(token, source, name, transformKind));
export const svgLengths = (source: SVGSource, name: string) => new SVGAnimatedLengthList(token, new SVGLengthList(token, source, name, lengthKind));
export const svgNumbers = (source: SVGSource, name: string) => new SVGAnimatedNumberList(token, new SVGNumberList(token, source, name, numberKind));
export const svgPoints = (source: SVGSource) => new SVGPointList(token, source, "points", pointKind);
export const svgNumber = (source: SVGSource, name: string, fallback: number, place?: number) => new SVGAnimatedNumber(token, source, name, fallback, place);
export const svgKeyword = (source: SVGSource, name: string, keywords: Keywords, fallback: number) =>
  new SVGAnimatedEnumeration(token, source, name, keywords, fallback);
export const svgAngle = (source: SVGSource) => new SVGAnimatedAngle(token, markerAngle(source));
export const svgAspectRatio = (source: SVGSource) => new SVGAnimatedPreserveAspectRatio(token, new SVGPreserveAspectRatio(token, source));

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
function parseTransforms(text: string): Transform[] {
  const found: Transform[] = [];
  const each = /[\t\n\f\r ,]*(matrix|translate|scale|rotate|skewX|skewY)[\t\n\f\r ]*\(([^()]*)\)/y;
  while (each.lastIndex < text.length) {
    const from = each.lastIndex;
    const match = each.exec(text);
    if (match === null) return text.slice(from).trim() === "" ? found : [];
    const [, name, inner] = match, values = numbers(inner);
    const matrix = values && transformMatrix(name, values);
    if (!values || !matrix) return [];
    // One number stands for two in these.
    if (values.length === 1 && name === "translate") values.push(0);
    if (values.length === 1 && name === "scale") values.push(values[0]);
    found.push({
      type: transformTypes[name], angle: name === "rotate" || name.startsWith("skew") ? values[0] : 0, matrix, text: `${name}(${values.join(" ")})`,
    });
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
  parseTransforms(source.attribute("transform") ?? "").reduce<Matrix4>((all, { matrix }) => multiply(all, matrix), identity4);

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
  SVGLengthList, SVGAnimatedLengthList, SVGNumber, SVGNumberList, SVGAnimatedNumberList, SVGAnimatedNumber, SVGPointList,
  SVGAngle, SVGAnimatedAngle, SVGAnimatedEnumeration, SVGPreserveAspectRatio, SVGAnimatedPreserveAspectRatio, SVGUnitTypes,
};
webInterfaces(...Object.values(svgInterfaces));
for (const type of [SVGLength, SVGTransform, SVGAngle, SVGPreserveAspectRatio, SVGUnitTypes]) constants(type, { ...type } as unknown as Record<string, number>);
