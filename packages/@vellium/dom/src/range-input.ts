// SPDX-License-Identifier: MIT
// The track and thumb of <input type=range>, in a shadow tree of its own, and
// the pointer and keys that move them.

import { alignedInputNumber, HTMLInputElement, implementsNode, queueDocumentTask, setAccessibleValue } from "./document.js";
import type { Element, HTMLElement } from "./document.js";
import { computed } from "./editing/copy.js";
import { dispatchTrustedEvent, Event } from "./events.js";
import { inputControl } from "./input-controls.js";
import type { PartMaker } from "./input-controls.js";

/** Author styles reach the parts as ::-webkit-slider-runnable-track and ::-webkit-slider-thumb. */
type Slider = { container: HTMLElement; before: HTMLElement; thumb: HTMLElement; after: HTMLElement; checking: boolean };
export type SliderDrag = { input: HTMLInputElement; value: string };

const sliders = new WeakMap<Element, Slider>();

const box = (element: Element) =>
  (element as Element & { getBoundingClientRect(): { left: number; width: number } }).getBoundingClientRect();
const limits = (input: HTMLInputElement): [number, number] => [alignedInputNumber(input, -Infinity, 0), alignedInputNumber(input, Infinity, 0)];

function build(input: HTMLInputElement, part: PartMaker): HTMLElement {
  const container = part("-vellium-slider-container", null);
  // As nearly all are, so that a script that measures it at once gets its height.
  container.setAttribute("native", "");
  const track = part("-webkit-slider-runnable-track", container);
  const [before, thumb, after] = ["-vellium-slider-before", "-webkit-slider-thumb", "-vellium-slider-after"].map(name => part(name, track));
  sliders.set(input, { container, before, thumb, after, checking: false });
  return container;
}

/** `appearance: none` takes the platform's look off the parts, which no selector can tell. */
export function checkAppearance(element: HTMLElement, parts: { container: HTMLElement; checking: boolean }): void {
  if (parts.checking) return;
  parts.checking = true;
  queueDocumentTask(element.ownerDocument, () => {
    parts.checking = false;
    if (element.isConnected) parts.container.toggleAttribute("native", computed(element, "appearance") !== "none");
  });
}

/** Bring a range input's parts up to date with its value and style. */
function sync(input: HTMLInputElement, cause: string): void {
  const slider = sliders.get(input)!;
  const [min, max] = limits(input);
  const fraction = max > min ? (Number(input.value) - min) / (max - min) : 0;
  // The space left beside the thumb, margins included, divides in this ratio.
  slider.before.style.setProperty("flex-grow", String(fraction));
  slider.after.style.setProperty("flex-grow", String(1 - fraction));
  if (cause === "new" || cause === "class" || cause === "style") checkAppearance(input, slider);
}

function setValue(input: HTMLInputElement, value: number, time: number): void {
  const previous = input.value;
  setAccessibleValue(input, value, time, false);
  if (input.value !== previous) dispatchTrustedEvent(input, new Event("input", { bubbles: true, composed: true }), time);
}

/** Center the thumb on the pointer, as Chromium does wherever it was held. */
function moveTo(input: HTMLInputElement, x: number, time: number): void {
  const { before, thumb, after } = sliders.get(input)!;
  const room = box(before).width + box(after).width;
  const rtl = computed(input, "direction") === "rtl";
  const start = rtl ? after : before;
  const at = Math.max(0, Math.min(1, room === 0 ? 0 : (x - box(thumb).width / 2 - box(start).left) / room));
  const [min, max] = limits(input);
  if (thumb.isConnected) setValue(input, min + (rtl ? 1 - at : at) * (max - min), time);
}

/** Take hold of the slider under a press, which brings the thumb there if it is elsewhere. */
export function pressSlider(chain: readonly Element[], x: number, time: number): SliderDrag | null {
  const input = chain.find(element => implementsNode(element, HTMLInputElement) && sliders.has(element)) as HTMLInputElement | undefined;
  if (input === undefined || input.type !== "range" || input.disabled) return null;
  const { value } = input;
  if (!chain.includes(sliders.get(input)!.thumb)) moveTo(input, x, time);
  return { input, value };
}

export function dragSlider({ input }: SliderDrag, x: number, time: number): void {
  if (input.isConnected && input.type === "range") moveTo(input, x, time);
}

export function releaseSlider({ input, value }: SliderDrag, time: number): void {
  if (input.isConnected && input.value !== value) dispatchTrustedEvent(input, new Event("change", { bubbles: true }), time);
}

/** Whether a key moves a focused slider. */
function sliderKey(input: HTMLInputElement, key: string, time: number): boolean {
  const [min, max] = limits(input);
  const now = Number(input.value);
  const rtl = computed(input, "direction") === "rtl";
  const step = (direction: -1 | 1) => alignedInputNumber(input, now, direction);
  const page = Math.max((max - min) / 10, step(1) - now);
  let next: number;
  switch (key) {
    case "ArrowLeft": next = step(rtl ? 1 : -1); break;
    case "ArrowRight": next = step(rtl ? -1 : 1); break;
    case "ArrowDown": next = step(-1); break;
    case "ArrowUp": next = step(1); break;
    case "PageDown": next = now - page; break;
    case "PageUp": next = now + page; break;
    case "Home": next = min; break;
    case "End": next = max; break;
    default: return false;
  }
  const before = input.value;
  setValue(input, next, time);
  if (input.value !== before) dispatchTrustedEvent(input, new Event("change", { bubbles: true }), time);
  return true;
}

inputControl(["range"], {
  watches: new Set(["type", "min", "max", "step", "value", "class", "style"]),
  build, sync,
  dropped(input) { sliders.delete(input); },
  key(input, event, time) {
    if (event.type !== "keydown" || event.ctrlKey || event.altKey || event.metaKey) return undefined;
    return sliderKey(input, event.key, time) || undefined;
  },
});
