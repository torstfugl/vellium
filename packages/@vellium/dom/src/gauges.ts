// SPDX-License-Identifier: MIT
// The bars of <progress> and <meter>, in shadow trees of their own. Author
// styles reach the parts by Chromium's names, such as ::-webkit-progress-value.

import { attributeChanged, buildParts, controlShadow, HTMLElement } from "./document.js";
import type { HTMLMeterElement, HTMLProgressElement } from "./form-elements.js";
import { checkAppearance } from "./range-input.js";

type Gauge = { container: HTMLElement; value: HTMLElement; checking: boolean };
const gauges = new WeakMap<HTMLElement, Gauge>();

function build(element: HTMLElement): Gauge {
  const { localName } = element;
  const part = (name: string, parent: { appendChild(child: HTMLElement): unknown }) => {
    const child = element.ownerDocument.createElement("div") as HTMLElement;
    child.setAttribute("part", name);
    parent.appendChild(child);
    return child;
  };
  const container = part(`-webkit-${localName}-inner-element`, controlShadow(element));
  const bar = part(`-webkit-${localName}-bar`, container);
  const value = part(`-webkit-${localName}-value`, bar);
  part(`-vellium-${localName}-edge`, bar);
  return { container, value, checking: false };
}

/** Chromium's name for the bar of a value in the best range, beside it or further off. */
function region({ value, low, high, optimum }: HTMLMeterElement): string {
  const at = value < low ? 0 : value > high ? 2 : 1;
  const best = optimum < low ? 0 : optimum > high ? 2 : 1;
  return ["optimum", "suboptimum", "even-less-good"][at === best ? 0 : best === 1 ? 1 : Math.abs(at - best)];
}

function sync(element: HTMLElement, styled = true): void {
  let gauge = gauges.get(element);
  if (gauge === undefined) {
    if (!element.isConnected) return;
    gauges.set(element, gauge = build(element));
    styled = true;
  }
  let fraction: number;
  if (element.localName === "progress") fraction = (element as HTMLProgressElement).position;
  else {
    const meter = element as HTMLMeterElement;
    fraction = meter.max > meter.min ? (meter.value - meter.min) / (meter.max - meter.min) : 0;
    const part = `-webkit-meter-${region(meter)}-value`;
    if (gauge.value.getAttribute("part") !== part) gauge.value.setAttribute("part", part);
  }
  gauge.container.toggleAttribute("indeterminate", fraction < 0);
  if (fraction < 0) gauge.value.style.removeProperty("width");
  else gauge.value.style.setProperty("width", fraction * 100 + "%");
  if (styled) checkAppearance(element, gauge);
}

for (const name of ["progress", "meter"]) buildParts(name, element => sync(element));

const watched = new Set(["value", "min", "max", "low", "high", "optimum"]);
/** Has the bars follow the attributes of an element's class. */
export function followAttributes(prototype: HTMLElement): void {
  prototype[attributeChanged] = function (this: HTMLElement, name: string, oldValue?: string | null): void {
    HTMLElement.prototype[attributeChanged].call(this, name, oldValue);
    const styled = name === "class" || name === "style";
    if (gauges.has(this) && (styled || watched.has(name))) sync(this, styled);
  };
}
