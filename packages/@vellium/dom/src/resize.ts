// SPDX-License-Identifier: MIT
// Dragging the grip that the CSS `resize` property gives a box.

import { hasLayout, nativeRead } from "./document.js";
import type { Element, HTMLElement } from "./document.js";

/** The engine's answer for a point on the grip of an element. */
type Grip = {
  /** The border box, and the size that `width` and `height` set. */
  box: [number, number];
  own: [number, number];
  axes: [boolean, boolean];
  /** The grip is in the left corner, and the box grows to the left. */
  left: boolean;
  /** Maps a client point to the plane of the box as it was when pressed. */
  map: number[];
};
export type GripDrag = { element: HTMLElement; grip: Grip; from: [number, number]; moved: [number, number] };

/** Chromium leaves this much of the border box. */
const MINIMUM = 15;

function toBox([a, b, c, d, e, f, g, h, i]: number[], x: number, y: number): [number, number] {
  [x, y] = [Math.floor(x), Math.floor(y)];
  const w = g! * x + h! * y + i!;
  return [(a! * x + b! * y + c!) / w, (d! * x + e! * y + f!) / w];
}

/** Take hold of the grip of `element`, if the point is on it. */
export function pressGrip(element: Element, x: number, y: number): GripDrag | null {
  if (!element.isConnected || !hasLayout(element)) return null;
  const answer = nativeRead(element, 26, { x: Math.floor(x), y: Math.floor(y) }) as string;
  if (answer === "") return null;
  const grip = JSON.parse(answer) as Grip;
  const from = toBox(grip.map, x, y).map(Math.round) as [number, number];
  return { element: element as HTMLElement, grip, from, moved: [0, 0] };
}

/** Bring the corner of the box to the pointer with an inline width and height. */
export function dragGrip({ element, grip, from, moved }: GripDrag, x: number, y: number): void {
  if (!element.isConnected) return;
  const to = toBox(grip.map, x, y);
  for (const axis of [0, 1] as const) {
    const away = (to[axis] - from[axis]) * (grip.left && axis === 0 ? -1 : 1);
    const by = Math.max(MINIMUM - grip.box[axis], away);
    if (!grip.axes[axis] || by === moved[axis]) continue;
    moved[axis] = by;
    const size = Math.max(0, Math.round(grip.own[axis] + by));
    element.style.setProperty(axis === 0 ? "width" : "height", `${size}px`);
  }
}
