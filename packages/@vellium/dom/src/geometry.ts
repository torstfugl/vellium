// SPDX-License-Identifier: MIT
// The Geometry Interfaces: points, rectangles, quads and matrices.

import { indexed } from "./collections.js";
import { DOMException } from "./events.js";
import { webInterfaces } from "./interfaces.js";
import {
  identity4, inverse, multiply, rotationAbout, scaledAbout, skewing, translated, turned, type Matrix4,
} from "./matrix.js";
import { parseTransform } from "./transform-text.js";

export type Rect = { x: number; y: number; width: number; height: number };
type PointInit = { x?: number; y?: number; z?: number; w?: number } | null;
type QuadInit = { p1?: PointInit; p2?: PointInit; p3?: PointInit; p4?: PointInit } | null;

const flatNames = { a: 0, b: 1, c: 4, d: 5, e: 12, f: 13 } as const;
const names2D = { m11: 0, m12: 1, m21: 4, m22: 5, m41: 12, m42: 13 } as const;
const names3D = { m13: 2, m14: 3, m23: 6, m24: 7, m31: 8, m32: 9, m33: 10, m34: 11, m43: 14, m44: 15 } as const;
const allNames = { ...names2D, ...names3D };
export type MatrixInit = Partial<Record<keyof typeof flatNames | keyof typeof allNames, number>> & { is2D?: boolean };

function dictionary<T extends object>(value: T | null | undefined, name: string): Partial<T> {
  if (value === undefined || value === null) return {};
  if (typeof value !== "object" && typeof value !== "function") throw new TypeError(`The provided value is not of type '${name}'.`);
  return value;
}

let writePoint: (target: DOMPointReadOnly, name: "x" | "y" | "z" | "w", value: number) => void;

export class DOMPointReadOnly {
  #x: number;
  #y: number;
  #z: number;
  #w: number;
  constructor(x = 0, y = 0, z = 0, w = 1) {
    this.#x = Number(x);
    this.#y = Number(y);
    this.#z = Number(z);
    this.#w = Number(w);
  }
  static fromPoint(other?: PointInit): DOMPointReadOnly { return point(other, DOMPointReadOnly); }
  get x(): number { return this.#x; }
  get y(): number { return this.#y; }
  get z(): number { return this.#z; }
  get w(): number { return this.#w; }
  matrixTransform(init?: MatrixInit | null): DOMPoint {
    const { m } = fixedMatrix(init);
    const { x, y, z, w } = this;
    const at = (row: number) => m[row] * x + m[row + 4] * y + m[row + 8] * z + m[row + 12] * w;
    return new DOMPoint(at(0), at(1), at(2), at(3));
  }
  toJSON() { return { x: this.x, y: this.y, z: this.z, w: this.w }; }

  static {
    writePoint = (target, name, value) => {
      value = Number(value);
      if (name === "x") target.#x = value;
      else if (name === "y") target.#y = value;
      else if (name === "z") target.#z = value;
      else target.#w = value;
    };
  }
}

function point<T>(init: PointInit | undefined, type: new (x?: number, y?: number, z?: number, w?: number) => T): T {
  const { x, y, z, w } = dictionary(init, "DOMPointInit");
  return new type(x, y, z, w);
}

export class DOMPoint extends DOMPointReadOnly {
  static override fromPoint(other?: PointInit): DOMPoint { return point(other, DOMPoint); }
  override get x(): number { return super.x; }
  override set x(value: number) { writePoint(this, "x", value); }
  override get y(): number { return super.y; }
  override set y(value: number) { writePoint(this, "y", value); }
  override get z(): number { return super.z; }
  override set z(value: number) { writePoint(this, "z", value); }
  override get w(): number { return super.w; }
  override set w(value: number) { writePoint(this, "w", value); }
}

let writeRect: (target: DOMRectReadOnly, name: keyof Rect, value: number) => void;

export class DOMRectReadOnly {
  #x: number;
  #y: number;
  #width: number;
  #height: number;
  constructor(x = 0, y = 0, width = 0, height = 0) {
    this.#x = Number(x);
    this.#y = Number(y);
    this.#width = Number(width);
    this.#height = Number(height);
  }
  static fromRect(other?: Partial<Rect> | null): DOMRectReadOnly { return rectangle(other, DOMRectReadOnly); }
  get x(): number { return this.#x; }
  get y(): number { return this.#y; }
  get width(): number { return this.#width; }
  get height(): number { return this.#height; }
  get top(): number { return Math.min(this.#y, this.#y + this.#height); }
  get right(): number { return Math.max(this.#x, this.#x + this.#width); }
  get bottom(): number { return Math.max(this.#y, this.#y + this.#height); }
  get left(): number { return Math.min(this.#x, this.#x + this.#width); }
  toJSON() {
    const { x, y, width, height, top, right, bottom, left } = this;
    return { x, y, width, height, top, right, bottom, left };
  }

  static {
    writeRect = (target, name, value) => {
      value = Number(value);
      if (name === "x") target.#x = value;
      else if (name === "y") target.#y = value;
      else if (name === "width") target.#width = value;
      else target.#height = value;
    };
  }
}

function rectangle<T>(init: Partial<Rect> | null | undefined, type: new (x?: number, y?: number, width?: number, height?: number) => T): T {
  const { x, y, width, height } = dictionary(init, "DOMRectInit");
  return new type(x, y, width, height);
}

export class DOMRect extends DOMRectReadOnly {
  static override fromRect(other?: Partial<Rect> | null): DOMRect { return rectangle(other, DOMRect); }
  override get x(): number { return super.x; }
  override set x(value: number) { writeRect(this, "x", value); }
  override get y(): number { return super.y; }
  override set y(value: number) { writeRect(this, "y", value); }
  override get width(): number { return super.width; }
  override set width(value: number) { writeRect(this, "width", value); }
  override get height(): number { return super.height; }
  override set height(value: number) { writeRect(this, "height", value); }
}

const token = Symbol("DOMRectList constructor");
const rectLists = new WeakMap<object, readonly DOMRect[]>();

export class DOMRectList implements Iterable<DOMRect> {
  readonly [index: number]: DOMRect;
  declare [Symbol.iterator]: () => IterableIterator<DOMRect>;
  constructor(check?: symbol, rects: readonly DOMRect[] = []) {
    if (check !== token) throw new TypeError("Illegal constructor");
    const proxy = indexed(this, () => rects);
    rectLists.set(proxy, rects);
    return proxy;
  }
  get length(): number { return rectLists.get(this)!.length; }
  item(index: number): DOMRect | null {
    if (arguments.length === 0) throw new TypeError("item requires an index");
    return rectLists.get(this)![index >>> 0] ?? null;
  }
}

/** The list that getClientRects() returns, which later changes leave alone. */
export function rectList(rects: readonly Rect[]): DOMRectList {
  return new DOMRectList(token, rects.map(({ x, y, width, height }) => new DOMRect(x, y, width, height)));
}

export class DOMQuad {
  #points: readonly DOMPoint[];
  constructor(p1?: PointInit, p2?: PointInit, p3?: PointInit, p4?: PointInit) {
    this.#points = [p1, p2, p3, p4].map(init => DOMPoint.fromPoint(init));
  }
  static fromRect(other?: Partial<Rect> | null): DOMQuad {
    const { x, y, width, height } = DOMRectReadOnly.fromRect(other);
    return new DOMQuad({ x, y }, { x: x + width, y }, { x: x + width, y: y + height }, { x, y: y + height });
  }
  static fromQuad(other?: QuadInit): DOMQuad {
    const { p1, p2, p3, p4 } = dictionary(other, "DOMQuadInit");
    return new DOMQuad(p1, p2, p3, p4);
  }
  get p1(): DOMPoint { return this.#points[0]; }
  get p2(): DOMPoint { return this.#points[1]; }
  get p3(): DOMPoint { return this.#points[2]; }
  get p4(): DOMPoint { return this.#points[3]; }
  getBounds(): DOMRect {
    const xs = this.#points.map(({ x }) => x), ys = this.#points.map(({ y }) => y);
    const [left, top] = [Math.min(...xs), Math.min(...ys)];
    return new DOMRect(left, top, Math.max(...xs) - left, Math.max(...ys) - top);
  }
  toJSON() { return { p1: this.p1, p2: this.p2, p3: this.p3, p4: this.p4 }; }
}

type MatrixState = { m: Matrix4; is2D: boolean };

/** The values of a DOMMatrixInit, after the standard's checks of its two sets of names. */
function fixedMatrix(init: MatrixInit | null | undefined): MatrixState {
  if (init instanceof DOMMatrixReadOnly) return stateOf(init);
  const source = dictionary(init, "DOMMatrixInit") as MatrixInit;
  const read = (name: keyof MatrixInit) => source[name] === undefined ? undefined : Number(source[name]);
  const m = [...identity4];
  const is2D = source.is2D === undefined ? undefined : Boolean(source.is2D);
  for (const [index, short] of (Object.keys(flatNames) as (keyof typeof flatNames)[]).entries()) {
    const long = (Object.keys(names2D) as (keyof typeof names2D)[])[index];
    const [first, second] = [read(short), read(long)];
    if (first !== undefined && second !== undefined && first !== second && !(Number.isNaN(first) && Number.isNaN(second))) {
      throw new TypeError(`The '${short}' property should equal the '${long}' property.`);
    }
    m[names2D[long]] = second ?? first ?? identity4[names2D[long]];
  }
  let flat = true;
  for (const [name, index] of Object.entries(names3D) as [keyof typeof names3D, number][]) {
    m[index] = read(name) ?? identity4[index];
    if (m[index] !== identity4[index]) flat = false;
  }
  if (is2D === true && !flat) throw new TypeError("The is2D member is set to true but the input matrix is a 3d matrix.");
  return { m, is2D: is2D ?? flat };
}

function readText(text: string): MatrixState {
  try {
    const { matrix, is2D } = parseTransform(text);
    return { m: matrix, is2D };
  } catch (error) {
    if (error instanceof SyntaxError) throw new DOMException(`Failed to parse '${text}'.`, "SyntaxError");
    throw error;
  }
}

function fromSequence(values: ArrayLike<number>): MatrixState {
  if (values.length === 6) {
    const [a, b, c, d, e, f] = Array.from(values);
    return { m: [a, b, 0, 0, c, d, 0, 0, 0, 0, 1, 0, e, f, 0, 1], is2D: true };
  }
  if (values.length === 16) return { m: Array.from(values), is2D: false };
  throw new TypeError("The sequence must contain 6 elements for a 2D matrix or 16 elements for a 3D matrix.");
}

/** Text can only be parsed where there is a document, not in a worker. */
let takesText = true;
export function withoutMatrixText(): void { takesText = false; }

let stateOf: (matrix: DOMMatrixReadOnly) => MatrixState;
let setState: (matrix: DOMMatrixReadOnly, state: MatrixState) => void;

export class DOMMatrixReadOnly {
  #state: MatrixState;

  constructor(init?: string | Iterable<number>) {
    if (init === undefined) this.#state = { m: identity4, is2D: true };
    else if (typeof init === "object" && init !== null && typeof init[Symbol.iterator] === "function") {
      this.#state = fromSequence(Array.from(init, Number));
    } else if (takesText) this.#state = readText(String(init));
    else throw new TypeError("DOMMatrix can't be constructed with strings on workers.");
  }

  static {
    stateOf = matrix => matrix.#state;
    setState = (matrix, state) => { matrix.#state = state; };
  }

  static fromMatrix(other?: MatrixInit | null): DOMMatrixReadOnly { return made(DOMMatrixReadOnly, fixedMatrix(other)); }
  static fromFloat32Array(array: Float32Array): DOMMatrixReadOnly { return made(DOMMatrixReadOnly, typed(array, "Float32Array")); }
  static fromFloat64Array(array: Float64Array): DOMMatrixReadOnly { return made(DOMMatrixReadOnly, typed(array, "Float64Array")); }

  get is2D(): boolean { return this.#state.is2D; }
  get isIdentity(): boolean { return this.#state.m.every((value, index) => value === identity4[index]); }

  translate(tx = 0, ty = 0, tz = 0): DOMMatrix { return copy(this).translateSelf(tx, ty, tz); }
  scale(scaleX = 1, scaleY?: number, scaleZ = 1, originX = 0, originY = 0, originZ = 0): DOMMatrix {
    return copy(this).scaleSelf(scaleX, scaleY, scaleZ, originX, originY, originZ);
  }
  scaleNonUniform(scaleX = 1, scaleY = 1): DOMMatrix { return copy(this).scaleSelf(scaleX, scaleY); }
  scale3d(scale = 1, originX = 0, originY = 0, originZ = 0): DOMMatrix {
    return copy(this).scale3dSelf(scale, originX, originY, originZ);
  }
  rotate(rotX = 0, rotY?: number, rotZ?: number): DOMMatrix { return copy(this).rotateSelf(rotX, rotY, rotZ); }
  rotateFromVector(x = 0, y = 0): DOMMatrix { return copy(this).rotateFromVectorSelf(x, y); }
  rotateAxisAngle(x = 0, y = 0, z = 0, angle = 0): DOMMatrix { return copy(this).rotateAxisAngleSelf(x, y, z, angle); }
  skewX(sx = 0): DOMMatrix { return copy(this).skewXSelf(sx); }
  skewY(sy = 0): DOMMatrix { return copy(this).skewYSelf(sy); }
  multiply(other?: MatrixInit | null): DOMMatrix { return copy(this).multiplySelf(other); }
  flipX(): DOMMatrix { return copy(this).multiplySelf({ a: -1 }); }
  flipY(): DOMMatrix { return copy(this).multiplySelf({ d: -1 }); }
  inverse(): DOMMatrix { return copy(this).invertSelf(); }

  transformPoint(init?: PointInit): DOMPoint { return DOMPointReadOnly.fromPoint(init).matrixTransform(this as MatrixInit); }
  toFloat32Array(): Float32Array { return new Float32Array(this.#state.m); }
  toFloat64Array(): Float64Array { return new Float64Array(this.#state.m); }

  toString(): string {
    const { m, is2D } = this.#state;
    if (!m.every(Number.isFinite)) throw new DOMException("DOMMatrix cannot be serialized with NaN or Infinity values.", "InvalidStateError");
    return is2D ? `matrix(${Object.values(flatNames).map(index => m[index]).join(", ")})` : `matrix3d(${m.join(", ")})`;
  }
  toJSON(): Record<string, number | boolean> {
    const { m, is2D } = this.#state;
    const result: Record<string, number | boolean> = {};
    for (const [name, index] of Object.entries(flatNames)) result[name] = m[index];
    for (let index = 0; index < 16; index++) result[`m${(index >> 2) + 1}${(index & 3) + 1}`] = m[index];
    return { ...result, is2D, isIdentity: this.isIdentity };
  }
}
// DOMMatrix can also set them.
export interface DOMMatrixReadOnly extends Record<keyof typeof flatNames | keyof typeof allNames, number> {}

export class DOMMatrix extends DOMMatrixReadOnly {
  static override fromMatrix(other?: MatrixInit | null): DOMMatrix { return made(DOMMatrix, fixedMatrix(other)); }
  static override fromFloat32Array(array: Float32Array): DOMMatrix { return made(DOMMatrix, typed(array, "Float32Array")); }
  static override fromFloat64Array(array: Float64Array): DOMMatrix { return made(DOMMatrix, typed(array, "Float64Array")); }

  multiplySelf(other?: MatrixInit | null): DOMMatrix {
    const right = fixedMatrix(other), left = stateOf(this);
    return assign(this, multiply(left.m, right.m), left.is2D && right.is2D);
  }
  preMultiplySelf(other?: MatrixInit | null): DOMMatrix {
    const left = fixedMatrix(other), right = stateOf(this);
    return assign(this, multiply(left.m, right.m), left.is2D && right.is2D);
  }
  translateSelf(tx = 0, ty = 0, tz = 0): DOMMatrix {
    const { m, is2D } = stateOf(this);
    return assign(this, translated(m, Number(tx), Number(ty), Number(tz)), is2D && Number(tz) === 0);
  }
  scaleSelf(scaleX = 1, scaleY?: number, scaleZ = 1, originX = 0, originY = 0, originZ = 0): DOMMatrix {
    const { m, is2D } = stateOf(this);
    const scale = [Number(scaleX), Number(scaleY ?? scaleX), Number(scaleZ)] as const;
    const origin = [Number(originX), Number(originY), Number(originZ)] as const;
    return assign(this, scaledAbout(m, scale, origin), is2D && scale[2] === 1 && origin[2] === 0);
  }
  scale3dSelf(scale = 1, originX = 0, originY = 0, originZ = 0): DOMMatrix {
    return this.scaleSelf(scale, scale, scale, originX, originY, originZ);
  }
  rotateSelf(rotX = 0, rotY?: number, rotZ?: number): DOMMatrix {
    let [x, y, z] = [Number(rotX), Number(rotY ?? 0), Number(rotZ ?? 0)];
    if (rotY === undefined && rotZ === undefined) [x, y, z] = [0, 0, x];
    const { m, is2D } = stateOf(this);
    return assign(this, turned(turned(turned(m, 0, 1, z), 2, 0, y), 1, 2, x), is2D && x === 0 && y === 0);
  }
  rotateFromVectorSelf(x = 0, y = 0): DOMMatrix {
    return this.rotateSelf(Math.atan2(Number(y), Number(x)) * 180 / Math.PI);
  }
  rotateAxisAngleSelf(x = 0, y = 0, z = 0, angle = 0): DOMMatrix {
    const { m, is2D } = stateOf(this);
    return assign(this, multiply(m, rotationAbout(Number(x), Number(y), Number(z), Number(angle))), is2D && Number(x) === 0 && Number(y) === 0);
  }
  skewXSelf(sx = 0): DOMMatrix { return skewed(this, Number(sx), 0); }
  skewYSelf(sy = 0): DOMMatrix { return skewed(this, 0, Number(sy)); }
  invertSelf(): DOMMatrix {
    const { m, is2D } = stateOf(this);
    const result = inverse(m);
    return result === null ? assign(this, identity4.map(() => NaN), false) : assign(this, result, is2D);
  }
  setMatrixValue(transformList: string): DOMMatrix {
    if (arguments.length === 0) throw new TypeError("setMatrixValue requires a transform list");
    setState(this, readText(String(transformList)));
    return this;
  }
}

function typed(array: Float32Array | Float64Array, name: string): MatrixState {
  if (Object.prototype.toString.call(array) !== `[object ${name}]`) throw new TypeError(`parameter 1 is not of type '${name}'.`);
  return fromSequence(array);
}

function made<T extends DOMMatrixReadOnly>(type: new () => T, state: MatrixState): T {
  const matrix = new type();
  setState(matrix, state);
  return matrix;
}
function copy(matrix: DOMMatrixReadOnly): DOMMatrix { return made(DOMMatrix, stateOf(matrix)); }

function assign(matrix: DOMMatrix, m: Matrix4, is2D: boolean): DOMMatrix {
  setState(matrix, { m, is2D });
  return matrix;
}
function skewed(matrix: DOMMatrix, x: number, y: number): DOMMatrix {
  const { m, is2D } = stateOf(matrix);
  return assign(matrix, multiply(m, skewing(x, y)), is2D);
}

for (const [name, index] of Object.entries({ ...flatNames, ...allNames })) {
  const get = { [name](this: DOMMatrixReadOnly) { return stateOf(this).m[index]; } }[name];
  Object.defineProperty(DOMMatrixReadOnly.prototype, name, { get, configurable: true, enumerable: true });
  const spatial = Object.values(names3D).includes(index as typeof names3D[keyof typeof names3D]);
  Object.defineProperty(DOMMatrix.prototype, name, {
    get,
    set(this: DOMMatrix, value: number) {
      value = Number(value);
      const { m, is2D } = stateOf(this);
      setState(this, { m: m.with(index, value), is2D: is2D && !(spatial && value !== identity4[index]) });
    },
    configurable: true, enumerable: true,
  });
}

const interfaces = { DOMPoint, DOMPointReadOnly, DOMRect, DOMRectReadOnly, DOMQuad, DOMMatrix, DOMMatrixReadOnly };
webInterfaces(...Object.values(interfaces), DOMRectList);
Object.defineProperty(DOMRectList.prototype, Symbol.iterator, { value: Array.prototype.values, writable: true, configurable: true });

/** The interfaces a worker has too. */
export function installGeometry(global: Record<PropertyKey, unknown>): void { Object.assign(global, interfaces); }
