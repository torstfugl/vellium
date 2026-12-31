// SPDX-License-Identifier: MIT
// The swatch of a color input, and the popup in which its color is picked:
// the colors of its <datalist> if it has one, or a field of all colors.

import { closePopup, make, openPopup, placeAgain, rectOf, toggleLook, valueBefore } from "./control-popup.js";
import type { PopupContent, PopupKey, PopupPoint } from "./control-popup.js";
import { HTMLElement, HTMLInputElement, writeByUser } from "./document.js";
import type { Element } from "./document.js";
import { inputControl } from "./input-controls.js";

type HSV = { hue: number; saturation: number; value: number };
type RGB = [red: number, green: number, blue: number];
const formats = [["R", "G", "B"], ["H", "S", "L"], ["HEX"]] as const;

const rgbOf = (color: string) => [1, 3, 5].map(at => parseInt(color.slice(at, at + 2), 16)) as RGB;
const hexOf = (rgb: RGB) => "#" + rgb.map(each => Math.round(each).toString(16).padStart(2, "0")).join("");
function toHSV([red, green, blue]: RGB, old?: HSV): HSV {
  const most = Math.max(red, green, blue), spread = most - Math.min(red, green, blue);
  const hue = spread === 0 ? old?.hue ?? 0 : most === red ? (green - blue) / spread * 60 : most === green ? 120 + (blue - red) / spread * 60 : 240 + (red - green) / spread * 60;
  // Black and gray keep the place that the color had.
  return { hue: (hue + 360) % 360, saturation: most === 0 ? old?.saturation ?? 0 : spread / most, value: most / 255 };
}
function toRGB({ hue, saturation, value }: HSV): RGB {
  return [5, 3, 1].map(offset => {
    const at = (offset + hue / 60) % 6;
    return 255 * (value - value * saturation * Math.max(0, Math.min(at, 4 - at, 1)));
  }) as RGB;
}
function toHSL({ hue, saturation, value }: HSV): number[] {
  const light = value * (1 - saturation / 2), room = Math.min(light, 1 - light);
  return [hue, room === 0 ? 0 : (value - light) / room * 100, light * 100].map(Math.round);
}
function fromHSL([hue, saturation, light]: number[]): HSV {
  const value = light / 100 + saturation / 100 * Math.min(light, 100 - light) / 100;
  return { hue: hue % 360, saturation: value === 0 ? 0 : 2 * (1 - light / 100 / value), value };
}

/** The colors that the page suggests. */
function suggestions(input: HTMLInputElement): string[] {
  const id = input.getAttribute("list");
  const list = id === null ? null : input.ownerDocument.getElementById(id);
  if (list?.localName !== "datalist") return [];
  return [...list.getElementsByTagName("option")].map(option => (option as HTMLElement & { value: string }).value.toLowerCase()).filter(color => /^#[0-9a-f]{6}$/.test(color));
}

function openColors(input: HTMLInputElement, time?: number): void {
  let color = toHSV(rgbOf(input.value));
  let format = 0;
  let stops: HTMLElement[] = [];
  let at = 0;
  /** What is typed into a text field before it is a color. */
  let draft: string | null = null;
  let held: HTMLElement | null = null;
  let suggested: Map<Element, string> | null = null;
  let content: HTMLElement;
  let parts: Record<"field" | "ring" | "now" | "hue" | "knob" | "values", HTMLElement>;

  const numbers = () => format === 0 ? toRGB(color).map(Math.round) : toHSL(color);
  const texts = () => format === 2 ? [hexOf(toRGB(color))] : numbers().map((each, index) => each + (format === 1 && index > 0 ? "%" : ""));
  const draw = () => {
    for (const [index, stop] of stops.entries()) toggleLook(stop, "focus", index === at);
    if (suggested !== null) return;
    const rgb = hexOf(toRGB(color));
    parts.field.style.setProperty("background-color", `hsl(${color.hue} 100% 50%)`);
    parts.ring.style.setProperty("left", color.saturation * 232 + "px");
    parts.ring.style.setProperty("top", (1 - color.value) * 138 + "px");
    parts.ring.style.setProperty("background-color", rgb);
    parts.now.style.setProperty("background-color", rgb);
    parts.knob.style.setProperty("left", (color.hue === 0 ? 0 : 1 - color.hue / 360) * 100 + "%");
    parts.knob.style.setProperty("background-color", `hsl(${color.hue} 100% 50%)`);
    parts.field.setAttribute("aria-valuetext", rgb);
    parts.hue.setAttribute("aria-valuenow", String(Math.round(color.hue)));
    for (const [index, text] of texts().entries()) stops[2 + index].textContent = draft !== null && at === 2 + index ? draft : text;
  };
  const write = (time: number | undefined) => {
    writeByUser(input, hexOf(toRGB(color)), time, false)();
    draw();
  };
  const fill = () => {
    parts.values.textContent = "";
    const names = formats[format];
    stops = [parts.field, parts.hue];
    for (const name of names) {
      const value = make(parts.values, format === 2 ? "value hex" : "value");
      const label = { R: "Red channel", G: "Green channel", B: "Blue channel", H: "Hue channel", S: "Saturation channel", L: "Lightness channel", HEX: "Hex color" }[name];
      stops.push(make(value, "text", "", { role: "textbox", "aria-label": label }));
      make(value, "").textContent = name;
    }
    const toggle = make(parts.values, "format", "", { role: "spinbutton", "aria-label": "Format toggler" });
    toggle.innerHTML = `<svg width="16" height="16" fill="none" stroke="currentColor"><path d="M5.5 6.5l2.5-2.5l2.5 2.5M5.5 9.5l2.5 2.5l2.5-2.5"/></svg>`;
    stops.push(toggle);
  };
  const showField = () => {
    suggested = null;
    content.textContent = "";
    const field = make(content, "field", "", { role: "slider", "aria-label": "Color well" });
    make(field, "shade");
    const ring = make(field, "ring");
    const bar = make(content, "bar");
    const now = make(bar, "now");
    const hue = make(bar, "hue", "", { role: "slider", "aria-label": "Hue slider" });
    hue.setAttribute("aria-valuemin", "0");
    hue.setAttribute("aria-valuemax", "360");
    parts = { field, ring, now, hue, knob: make(hue, "knob"), values: make(content, "values") };
    at = 0;
    fill();
    draw();
    placeAgain(input);
  };
  const take = (part: HTMLElement, { x, y }: PopupPoint, time: number) => {
    const box = rectOf(part);
    const [across, down] = [(x - box.left) / box.width, (y - box.top) / box.height].map(each => Math.max(0, Math.min(1, each)));
    color = part === parts.field ? { ...color, saturation: across, value: 1 - down } : { ...color, hue: (1 - across) * 360 % 360 };
    write(time);
  };
  const turn = (by: number) => {
    format = (format + by + formats.length) % formats.length;
    fill();
    at = stops.length - 1;
    draw();
  };
  /** Takes what is typed once it is a color. */
  const typed = (time: number) => {
    if (format === 2) {
      if (/^#?[0-9a-f]{6}$/i.test(draft!)) color = toHSV(rgbOf("#" + draft!.replace("#", "").toLowerCase()), color);
      else { draw(); return; }
    } else {
      const number = /^\d+%?$/.test(draft!) ? parseInt(draft!) : -1;
      const index = at - 2;
      if (number < 0 || number > (format === 0 ? 255 : index === 0 ? 360 : 100)) { draw(); return; }
      const all = numbers();
      all[index] = number;
      color = format === 0 ? toHSV(all as RGB, color) : fromHSL(all);
    }
    write(time);
  };
  const choose = (stop: Element, time: number) => {
    const picked = suggested!.get(stop);
    if (picked === undefined) { showField(); return; }
    writeByUser(input, picked, time, false)();
    closePopup(input, time);
  };
  const key = ({ key, shiftKey }: PopupKey, time: number) => {
    const stop: HTMLElement | undefined = stops[at];
    const editing = suggested === null && stop.getAttribute("role") === "textbox";
    if (key === "Escape") {
      const before = valueBefore(input);
      if (before === null) { closePopup(input, time); return; }
      writeByUser(input, before, time, false)();
      color = toHSV(rgbOf(before), color);
      draft = null;
      draw();
    } else if (key === "Tab") {
      draft = null;
      at = (Math.max(at, shiftKey ? 0 : -1) + (shiftKey ? -1 : 1) + stops.length) % stops.length;
      draw();
    } else if (suggested !== null) {
      const by = ({ ArrowLeft: -1, ArrowRight: 1, ArrowUp: -5, ArrowDown: 5 } as Record<string, number>)[key];
      if (key === "Enter" || key === " ") { if (stop !== undefined) choose(stop, time); }
      else if (by !== undefined) {
        at = Math.max(0, Math.min(stops.length - 1, at + (at < 0 ? 1 : by)));
        draw();
      }
    } else if (key === "Enter") closePopup(input, time);
    else if (editing) {
      if (key === "Backspace" || key === "Delete") draft = (draft ?? texts()[at - 2]).slice(0, -1);
      else if (key.length === 1) draft = (draft ?? "") + key;
      else return;
      typed(time);
    } else if (stop === stops.at(-1)) {
      if (key === "ArrowUp" || key === "ArrowDown") turn(key === "ArrowUp" ? -1 : 1);
    } else {
      const across = key === "ArrowLeft" ? -1 : key === "ArrowRight" ? 1 : 0, down = key === "ArrowUp" ? -1 : key === "ArrowDown" ? 1 : 0;
      if (across === 0 && down === 0) return;
      const between = (value: number, most: number) => Math.max(0, Math.min(most, value));
      if (stop === parts.field) color = { ...color, saturation: between(color.saturation + across / 232, 1), value: between(color.value - down / 138, 1) };
      else color = { ...color, hue: between(color.hue - (across + down) * 360 / 135, 359) };
      write(time);
    }
  };
  openPopup(input, {
    build(box) {
      content = make(box, "");
      const colors = suggestions(input);
      if (colors.length === 0) { showField(); return; }
      suggested = new Map();
      const swatches = make(content, "swatches");
      for (const each of colors) {
        const swatch = make(swatches, "swatch", "", { role: "button", "aria-label": each });
        swatch.style.setProperty("background-color", each);
        suggested.set(swatch, each);
        stops.push(swatch);
      }
      const other = make(content, "more", "", { role: "button" });
      other.textContent = "Other…";
      stops.push(other);
      at = colors.indexOf(input.value);
      draw();
    },
    key,
    press(chain, point, time) {
      const index = stops.findIndex(stop => chain.includes(stop));
      if (index < 0) return;
      if (index !== at) draft = null;
      at = index;
      held = suggested === null && index < 2 ? stops[index] : null;
      if (held !== null) take(held, point, time);
      else draw();
    },
    drag(point, time) { if (held !== null) take(held, point, time); },
    click(chain, time) {
      held = null;
      const stop = stops[at];
      if (!chain.includes(stop)) return;
      if (suggested !== null) choose(stop, time);
      else if (stop === stops.at(-1)) turn(1);
    },
  } satisfies PopupContent, time);
}

const swatches = new WeakMap<Element, HTMLElement>();
inputControl(["color"], {
  watches: new Set(["value", "type", "disabled"]),
  build(input, part) {
    const wrapper = part("-webkit-color-swatch-wrapper", null);
    wrapper.setAttribute("aria-hidden", "true");
    swatches.set(input, part("-webkit-color-swatch", wrapper));
    return wrapper;
  },
  sync(input, cause) {
    swatches.get(input)!.style.setProperty("background-color", input.value);
    if (cause === "disabled") closePopup(input);
  },
  dropped(input) {
    closePopup(input);
    swatches.delete(input);
  },
  leaving: closePopup,
  open: openColors,
});
