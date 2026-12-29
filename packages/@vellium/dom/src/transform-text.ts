// SPDX-License-Identifier: MIT
// The CSS transform list that `new DOMMatrix(text)` and setMatrixValue() take.
// There is no element, so only lengths that need none are allowed.

import { multiply, perspective, rotationAbout, scaling, skewing, translation, type Matrix4 } from "./matrix.js";

type Kind = "number" | "length" | "angle" | "percentage";
/** A value that is `calculated` moves into the range where a plain one is an error. */
type Quantity = { kind: Kind; value: number; calculated?: true };

const units: Record<string, readonly [Kind, number]> = {
  px: ["length", 1], in: ["length", 96], cm: ["length", 96 / 2.54], mm: ["length", 96 / 25.4], q: ["length", 96 / 101.6],
  pt: ["length", 96 / 72], pc: ["length", 16],
  deg: ["angle", 1], grad: ["angle", 0.9], rad: ["angle", 180 / Math.PI], turn: ["angle", 360],
};

class Reader {
  #at = 0;
  readonly #text: string;
  constructor(text: string) { this.#text = text; }

  /** Takes what the sticky expression matches here. */
  take(pattern: RegExp): string | null {
    pattern.lastIndex = this.#at;
    const match = pattern.exec(this.#text);
    if (match === null) return null;
    this.#at += match[0].length;
    return match[0];
  }
  space(): boolean { return this.take(/(?:[\t\n\f\r ]|\/\*[^]*?\*\/)+/y) !== null; }
  need(character: string): void {
    this.space();
    if (this.#text[this.#at] !== character) throw new SyntaxError(`Expected "${character}"`);
    this.#at++;
  }
  sees(character: string): boolean { return this.#text[this.#at] === character; }
  get done(): boolean { return this.#at === this.#text.length; }
}

function invalid(what: string): never { throw new SyntaxError(what); }

function same(left: Quantity, right: Quantity): Quantity {
  if (left.kind !== right.kind) invalid("Mixed types in a calculation");
  return right;
}

function sum(reader: Reader): Quantity {
  let left = product(reader);
  for (;;) {
    // The operators need white space on both sides.
    const operator = reader.take(/(?:[\t\n\f\r ]|\/\*[^]*?\*\/)+[+-](?=[\t\n\f\r ]|\/\*)/y);
    if (operator === null) return left;
    const right = same(left, product(reader));
    left = { kind: left.kind, value: left.value + (operator.endsWith("-") ? -right.value : right.value) };
  }
}

function product(reader: Reader): Quantity {
  let left = quantity(reader, true);
  for (;;) {
    const operator = reader.take(/(?:[\t\n\f\r ]|\/\*[^]*?\*\/)*[*/](?!\*)/y)?.at(-1);
    if (operator === undefined) return left;
    const right = quantity(reader, true);
    if (operator === "/") {
      if (right.kind !== "number") invalid("Division by a dimension");
      left = { kind: left.kind, value: left.value / right.value };
    } else {
      if (left.kind !== "number" && right.kind !== "number") invalid("Product of two dimensions");
      left = { kind: left.kind === "number" ? right.kind : left.kind, value: left.value * right.value };
    }
  }
}

function quantity(reader: Reader, inCalculation: boolean): Quantity {
  reader.space();
  if (inCalculation && reader.sees("(")) {
    reader.need("(");
    const inner = sum(reader);
    reader.need(")");
    return inner;
  }
  const number = reader.take(/[+-]?(?:\d*\.\d+|\d+)(?:e[+-]?\d+)?/iy);
  if (number !== null) {
    const unit = reader.take(/%|[a-z]+/iy)?.toLowerCase();
    if (unit === undefined) return { kind: "number", value: Number(number) };
    if (unit === "%") return { kind: "percentage", value: Number(number) };
    if (!Object.hasOwn(units, unit)) invalid(`The unit ${unit} needs an element`);
    const [kind, scale] = units[unit];
    return { kind, value: Number(number) * scale };
  }
  const name = reader.take(/(?:-webkit-)?(?:calc|min|max|clamp)\(/iy)?.toLowerCase().slice(0, -1) ?? invalid("Expected a number");
  const terms = [sum(reader)];
  reader.space();
  while (reader.sees(",")) {
    reader.need(",");
    terms.push(same(terms[0], sum(reader)));
    reader.space();
  }
  reader.need(")");
  const values = terms.map(({ value }) => value);
  const { kind } = terms[0];
  if (kind === "percentage") invalid("A percentage in a calculation");
  const calculated = true;
  if (name === "min") return { kind, value: Math.min(...values), calculated };
  if (name === "max") return { kind, value: Math.max(...values), calculated };
  if (name === "clamp") {
    if (values.length !== 3) invalid("clamp() takes three values");
    return { kind, value: Math.max(values[0], Math.min(values[1], values[2])), calculated };
  }
  if (values.length !== 1) invalid("calc() takes one value");
  return { kind, value: values[0], calculated };
}

function length({ kind, value }: Quantity): number {
  return kind === "length" || kind === "number" && value === 0 ? value : invalid("Expected a length");
}
function angle({ kind, value }: Quantity): number {
  return kind === "angle" || kind === "number" && value === 0 ? value : invalid("Expected an angle");
}
function number({ kind, value }: Quantity): number { return kind === "number" ? value : invalid("Expected a number"); }
function factor({ kind, value }: Quantity): number { return kind === "percentage" ? value / 100 : number({ kind, value }); }

type Function = { least: number; most: number; is3D?: true; matrix(args: Quantity[]): Matrix4 };

const functions: Record<string, Function> = {
  matrix: { least: 6, most: 6, matrix: args => {
    const [a, b, c, d, e, f] = args.map(number);
    return [a, b, 0, 0, c, d, 0, 0, 0, 0, 1, 0, e, f, 0, 1];
  } },
  matrix3d: { least: 16, most: 16, is3D: true, matrix: args => args.map(number) },
  translate: { least: 1, most: 2, matrix: ([x, y]) => translation(length(x), y ? length(y) : 0, 0) },
  translatex: { least: 1, most: 1, matrix: ([x]) => translation(length(x), 0, 0) },
  translatey: { least: 1, most: 1, matrix: ([y]) => translation(0, length(y), 0) },
  translatez: { least: 1, most: 1, is3D: true, matrix: ([z]) => translation(0, 0, length(z)) },
  translate3d: { least: 3, most: 3, is3D: true, matrix: ([x, y, z]) => translation(length(x), length(y), length(z)) },
  scale: { least: 1, most: 2, matrix: ([x, y]) => scaling(factor(x), factor(y ?? x), 1) },
  scalex: { least: 1, most: 1, matrix: ([x]) => scaling(factor(x), 1, 1) },
  scaley: { least: 1, most: 1, matrix: ([y]) => scaling(1, factor(y), 1) },
  scalez: { least: 1, most: 1, is3D: true, matrix: ([z]) => scaling(1, 1, factor(z)) },
  scale3d: { least: 3, most: 3, is3D: true, matrix: ([x, y, z]) => scaling(factor(x), factor(y), factor(z)) },
  rotate: { least: 1, most: 1, matrix: ([a]) => rotationAbout(0, 0, 1, angle(a)) },
  rotatex: { least: 1, most: 1, is3D: true, matrix: ([a]) => rotationAbout(1, 0, 0, angle(a)) },
  rotatey: { least: 1, most: 1, is3D: true, matrix: ([a]) => rotationAbout(0, 1, 0, angle(a)) },
  rotatez: { least: 1, most: 1, matrix: ([a]) => rotationAbout(0, 0, 1, angle(a)) },
  rotate3d: { least: 4, most: 4, is3D: true, matrix: ([x, y, z, a]) => rotationAbout(number(x), number(y), number(z), angle(a)) },
  skew: { least: 1, most: 2, matrix: ([x, y]) => skewing(angle(x), y ? angle(y) : 0) },
  skewx: { least: 1, most: 1, matrix: ([x]) => skewing(angle(x), 0) },
  skewy: { least: 1, most: 1, matrix: ([y]) => skewing(0, angle(y)) },
  perspective: { least: 1, most: 1, is3D: true, matrix: ([depth]) => {
    const value = length(depth);
    return perspective(value < 0 && !depth.calculated ? invalid("A perspective cannot be negative") : value);
  } },
};

/** The matrix of a transform list, or a SyntaxError. */
export function parseTransform(text: string): { matrix: Matrix4; is2D: boolean } {
  const reader = new Reader(text);
  let matrix: Matrix4 = translation(0, 0, 0);
  let is2D = true;
  if (text === "") return { matrix, is2D };
  reader.space();
  if (reader.take(/none(?![\w(-])/iy) !== null) {
    reader.space();
    return reader.done ? { matrix, is2D } : invalid("Unexpected text after none");
  }
  do {
    const name = reader.take(/[a-z][a-z0-9]*\(/iy)?.slice(0, -1).toLowerCase() ?? invalid("Expected a transform function");
    if (!Object.hasOwn(functions, name)) invalid(`${name}() is not a transform function`);
    const { least, most, is3D, matrix: build } = functions[name];
    const args: Quantity[] = [];
    if (name === "perspective" && (reader.space(), reader.take(/none(?=[\t\n\f\r )])/iy)) !== null) {
      reader.need(")");
      is2D = false;
      reader.space();
      continue;
    }
    for (;;) {
      args.push(quantity(reader, false));
      reader.space();
      if (!reader.sees(",")) break;
      reader.need(",");
    }
    // The end of the text closes the function, as everywhere in CSS.
    if (!reader.done) reader.need(")");
    if (args.length < least || args.length > most) invalid(`Wrong number of values in ${name}()`);
    matrix = multiply(matrix, build(args));
    if (is3D) is2D = false;
    reader.space();
  } while (!reader.done);
  return { matrix, is2D };
}
