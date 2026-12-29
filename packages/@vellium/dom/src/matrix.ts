// SPDX-License-Identifier: MIT
// 4x4 matrices in the order of DOMMatrix: m11, m12, m13, m14, m21, ...

export type Matrix4 = readonly number[];

export const identity4: Matrix4 = Object.freeze([1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1]);

/** The matrix that applies `right` and then `left` to a point. */
export function multiply(left: Matrix4, right: Matrix4): Matrix4 {
  const result: number[] = [];
  for (let column = 0; column < 16; column += 4) {
    for (let row = 0; row < 4; row++) {
      result.push(left[row] * right[column] + left[row + 4] * right[column + 1] +
        left[row + 8] * right[column + 2] + left[row + 12] * right[column + 3]);
    }
  }
  return result;
}

export function translation(x: number, y: number, z: number): Matrix4 { return [1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, x, y, z, 1]; }
export function scaling(x: number, y: number, z: number): Matrix4 { return [x, 0, 0, 0, 0, y, 0, 0, 0, 0, z, 0, 0, 0, 0, 1]; }

/** A quarter turn has no rounding error, as in Chromium. */
function sineAndCosine(degrees: number): [number, number] {
  const quarters = degrees / 90;
  if (Number.isInteger(quarters)) return [[0, 1], [1, 0], [0, -1], [-1, 0]][((quarters % 4) + 4) % 4] as [number, number];
  const radians = degrees * Math.PI / 180;
  return [Math.sin(radians), Math.cos(radians)];
}

/** `m` with a translation inside it. Only the last column can change. */
export function translated(m: Matrix4, x: number, y: number, z: number): Matrix4 {
  return m.map((value, index) => index < 12 ? value : m[index - 12] * x + m[index - 8] * y + m[index - 4] * z + value);
}

/** `m` with a scale inside it, about a point. */
export function scaledAbout(m: Matrix4, scale: readonly [number, number, number], origin: readonly [number, number, number]): Matrix4 {
  if (scale.every(value => value === 1)) return m;
  const [x, y, z] = origin;
  const about = x !== 0 || y !== 0 || z !== 0;
  if (about) m = translated(m, x, y, z);
  m = m.map((value, index) => index < 12 ? value * scale[index >> 2] : value);
  return about ? translated(m, -x, -y, -z) : m;
}

/** `m` with a turn inside it that takes the axis `from` towards the axis `to`. */
export function turned(m: Matrix4, from: 0 | 1 | 2, to: 0 | 1 | 2, degrees: number): Matrix4 {
  if (degrees === 0) return m;
  const [sin, cos] = sineAndCosine(degrees);
  const result = [...m];
  for (let row = 0; row < 4; row++) {
    const [first, second] = [m[from * 4 + row], m[to * 4 + row]];
    result[from * 4 + row] = first * cos + second * sin;
    result[to * 4 + row] = second * cos - first * sin;
  }
  return result;
}

export function rotationAbout(x: number, y: number, z: number, degrees: number): Matrix4 {
  const size = Math.hypot(x, y, z);
  if (!(size > 0)) return identity4;
  x /= size;
  y /= size;
  z /= size;
  const [sin, cos] = sineAndCosine(degrees);
  const rest = 1 - cos;
  return [
    cos + x * x * rest, x * y * rest + z * sin, x * z * rest - y * sin, 0,
    x * y * rest - z * sin, cos + y * y * rest, y * z * rest + x * sin, 0,
    x * z * rest + y * sin, y * z * rest - x * sin, cos + z * z * rest, 0,
    0, 0, 0, 1,
  ];
}

export function skewing(x: number, y: number): Matrix4 {
  return [1, Math.tan(y * Math.PI / 180), 0, 0, Math.tan(x * Math.PI / 180), 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1];
}

export function perspective(depth: number): Matrix4 {
  // A distance below one pixel counts as one.
  return [1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, -1 / Math.max(depth, 1), 0, 0, 0, 1];
}

/** The inverse, or null when there is none. */
export function inverse(m: Matrix4): Matrix4 | null {
  // The 2x2 determinants of the first and the last two columns.
  const minor = (at: number, a: number, b: number) => m[at + a] * m[at + 4 + b] - m[at + b] * m[at + 4 + a];
  const [s0, s1, s2, s3, s4, s5] = [minor(0, 0, 1), minor(0, 0, 2), minor(0, 0, 3), minor(0, 1, 2), minor(0, 1, 3), minor(0, 2, 3)];
  const [c0, c1, c2, c3, c4, c5] = [minor(8, 0, 1), minor(8, 0, 2), minor(8, 0, 3), minor(8, 1, 2), minor(8, 1, 3), minor(8, 2, 3)];
  const determinant = s0 * c5 - s1 * c4 + s2 * c3 + s3 * c2 - s4 * c1 + s5 * c0;
  if (determinant === 0 || !Number.isFinite(determinant)) return null;
  const adjugate = [
    m[5] * c5 - m[6] * c4 + m[7] * c3, -m[1] * c5 + m[2] * c4 - m[3] * c3,
    m[13] * s5 - m[14] * s4 + m[15] * s3, -m[9] * s5 + m[10] * s4 - m[11] * s3,
    -m[4] * c5 + m[6] * c2 - m[7] * c1, m[0] * c5 - m[2] * c2 + m[3] * c1,
    -m[12] * s5 + m[14] * s2 - m[15] * s1, m[8] * s5 - m[10] * s2 + m[11] * s1,
    m[4] * c4 - m[5] * c2 + m[7] * c0, -m[0] * c4 + m[1] * c2 - m[3] * c0,
    m[12] * s4 - m[13] * s2 + m[15] * s0, -m[8] * s4 + m[9] * s2 - m[11] * s0,
    -m[4] * c3 + m[5] * c1 - m[6] * c0, m[0] * c3 - m[1] * c1 + m[2] * c0,
    -m[12] * s3 + m[13] * s1 - m[14] * s0, m[8] * s3 - m[9] * s1 + m[10] * s0,
  ];
  const result = adjugate.map(value => value / determinant);
  return result.every(Number.isFinite) ? result : null;
}
