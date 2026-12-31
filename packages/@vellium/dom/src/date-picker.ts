// SPDX-License-Identifier: MIT
// What the popup of a date or time input shows: a month with its days or weeks,
// a list of months by year, or a column for each part of a time.

import { closePopup, look, make, openPopup, placeAgain, rectOf, toggleLook } from "./control-popup.js";
import type { PopupContent, PopupKey } from "./control-popup.js";
import { hasPart } from "./date-fields.js";
import { daysIntoWeek, firstWeekday, joinDate, languageOf, languageTag, splitDate } from "./date-format.js";
import type { DateParts, Language, PartName } from "./date-format.js";
import { HTMLElement, HTMLInputElement, writeByUser } from "./document.js";
import type { Element } from "./document.js";
import { around, DAY, stepsOf, toNumber } from "./input-values.js";

const ARROW = "M8 .5v15M1 7.5l7-7l7 7";

/** What a picker shows and changes, in the numbers of input-values.ts. */
type Picker = {
  input: HTMLInputElement;
  language: Language;
  tag: string;
  /** The value that is marked, which is that of today or now as long as the input has none. */
  at: number;
  chosen: boolean;
  least: number;
  most: number;
  /** The last one on the steps. */
  last: number;
  /** The value on the steps that is nearest. */
  nearest(value: number): number;
  /** Whether a day, week or month can be picked. */
  allowed(value: number): boolean;
  /** Has the input take a value. */
  pick(value: number, time: number): void;
};

/** Now by the clock on the wall, in the numbers of a type, with seconds if the steps have them. */
function today(type: string, step = 60_000): number {
  const now = new Date();
  const [seconds, part] = [step % 60_000 === 0 ? 0 : now.getSeconds(), step % 1000 === 0 ? 0 : now.getMilliseconds()];
  const wall = Date.UTC(now.getFullYear(), now.getMonth(), now.getDate(), now.getHours(), now.getMinutes(), seconds, part);
  const day = Math.floor(wall / DAY) * DAY;
  if (type === "month") return (now.getFullYear() - 1970) * 12 + now.getMonth();
  if (type === "week") return day - daysIntoWeek(day, 1) * DAY;
  return type === "date" ? day : type === "time" ? wall - day : wall;
}
const dayOf = (value: number) => Math.floor(value / DAY) * DAY;
const addMonths = (day: number, count: number): number => {
  const date = new Date(day);
  const last = new Date(Date.UTC(date.getUTCFullYear(), date.getUTCMonth() + count + 1, 0)).getUTCDate();
  return Date.UTC(date.getUTCFullYear(), date.getUTCMonth() + count, Math.min(date.getUTCDate(), last));
};
const monthNumber = (day: number) => (new Date(day).getUTCFullYear() - 1970) * 12 + new Date(day).getUTCMonth();

function pickerFor(input: HTMLInputElement): Picker {
  const { type } = input;
  const attribute = (name: string) => input.getAttribute(name);
  const [least, most] = [toNumber(type, attribute("min")) ?? -Infinity, toNumber(type, attribute("max")) ?? Infinity];
  const steps = stepsOf(type, { step: attribute("step"), min: attribute("min"), value: attribute("value") });
  const value = toNumber(type, input.value);
  const tag = languageTag(input);
  const start = value ?? today(type, steps?.step);
  // One that is out of its limits starts at the nearest.
  const limit = (value: number, up: boolean) =>
    type === "datetime-local" ? dayOf(value) + start - dayOf(start) : steps === null ? value : around(value, steps)[up ? 1 : 0];
  const near = type === "time" || least > most ? start : start < least ? limit(least, true) : start > most ? limit(most, false) : start;
  const picker: Picker = {
    input, tag, language: languageOf(tag), at: near, chosen: value === near, least, most, last: Number.isFinite(most) ? limit(most, false) : most,
    nearest(value) {
      if (steps === null || type === "datetime-local") return value;
      const [below, above] = around(value, steps);
      return value - below <= above - value ? below : above;
    },
    allowed(value) {
      if (type === "datetime-local") return value + DAY > least && value <= most;
      if (value < least || value > most) return false;
      if (steps === null) return true;
      const [below, above] = around(value, steps);
      return below === above;
    },
    pick(value, time) {
      picker.at = value;
      picker.chosen = true;
      writeByUser(input, joinDate(type, partsWithin(input, value)), time, false)();
    },
  };
  return picker;
}

/** The parts of a value that the input has fields for. */
function partsWithin(input: HTMLInputElement, value: number): DateParts {
  const parts = splitDate(input.type, value);
  for (const name of ["second", "millisecond"] as const) if (!hasPart(input, name)) delete parts[name];
  return parts;
}
/** `min` and `max` leave nothing to pick. */
const impossible = ({ least, most, input }: Picker) => least > most && input.type !== "time";
/** The next value in a direction that can be picked, as a step can leave some out. */
function nextAllowed(picker: Picker, value: number, by: number): number {
  for (let tries = 0; tries < 400 && !picker.allowed(value) && value > picker.least && value < picker.most; tries++) value += by;
  return value;
}

/** A piece of a popup: how it draws itself, and what keys and clicks do in it. */
type Piece = {
  draw(): void;
  key(key: PopupKey, time: number): void;
  click(chain: readonly Element[], time: number): void;
  /** The stops of Tab in it. The first is the grid itself, where the keys go. */
  stops: HTMLElement[];
};

/** Years, of which one shows its months. */
function yearList(box: HTMLElement, picker: Picker, at: () => number, allowed: (month: number) => boolean, picked: (month: number, time: number) => void) {
  const list = make(box, "years", "", { role: "grid" });
  const cells = new Map<Element, number>(), heads = new Map<Element, number>();
  let shown = Infinity;
  const draw = (open = Math.floor(at() / 12)) => {
    if (shown !== open) {
      list.textContent = "";
      cells.clear();
      heads.clear();
      for (let year = Math.max(1 - 1970, open - 60); year <= Math.min(275_760 - 1970, open + 60); year++) {
        const own = Array.from({ length: 12 }, (_, index) => year * 12 + index);
        if (year !== open && !own.some(allowed)) continue;
        heads.set(make(list, "year", picker.language.format(year + 1970, 1)), year);
        if (year !== open) continue;
        const months = make(list, "months");
        for (const month of own) cells.set(make(months, "month", picker.language.shortMonths[month - year * 12], { role: "gridcell" }), month);
      }
      shown = open;
      const [head] = [...heads].find(([, year]) => year === open)!;
      (list as HTMLElement & { scrollTop: number }).scrollTop += rectOf(head).top - rectOf(list).top;
    }
    for (const [cell, month] of cells) {
      const marked = month === at();
      look(cell, "month" + (marked ? " on at" : "") + (allowed(month) ? "" : " no"));
      cell.setAttribute("aria-selected", String(marked));
      cell.setAttribute("aria-label", `${picker.language.months[month - shown * 12]} ${shown + 1970}`);
    }
  };
  return {
    draw,
    click(chain: readonly Element[], time: number): void {
      const cell = chain.find(element => cells.has(element)), head = chain.find(element => heads.has(element));
      if (cell !== undefined && allowed(cells.get(cell)!)) picked(cells.get(cell)!, time);
      else if (head !== undefined) draw(heads.get(head)!);
    },
  };
}

/** The buttons below, of which the second picks today. */
function buttons(box: HTMLElement, picker: Picker, name: string, now: () => number, close: boolean) {
  const row = make(box, "bottom");
  const clear = make(row, "button", "Clear", { role: "button" });
  const present = make(row, "button", name, { role: "button" });
  return {
    stops: [clear, present],
    draw(): void { look(present, "button" + (picker.allowed(now()) ? "" : " no")); },
    /** Whether the click was for one of them. */
    click(chain: readonly Element[], time: number): boolean {
      if (chain.includes(clear)) {
        writeByUser(picker.input, "", time, false)();
        closePopup(picker.input, time);
      } else if (chain.includes(present) && picker.allowed(now())) {
        picker.pick(now(), time);
        if (close) closePopup(picker.input, time);
      } else return false;
      return true;
    },
  };
}

/** The days of a month, which stand for weeks in a week input. */
function calendar(box: HTMLElement, picker: Picker): Piece {
  const { input, language, tag } = picker;
  const weeks = input.type === "week", timed = input.type === "datetime-local";
  const dayNames = new Intl.DateTimeFormat(tag, { timeZone: "UTC", calendar: "gregory", dateStyle: "full" });
  const narrow = new Intl.DateTimeFormat(tag, { timeZone: "UTC", weekday: "narrow" });
  const first = firstWeekday(tag);
  const daysToMonday = (8 - first) % 7;
  const nextMonday = (day: number) => day + (7 - daysIntoWeek(day, 1)) % 7 * DAY;
  let month = monthNumber(picker.at);
  const view = make(box, "");
  const top = make(view, "top");
  const title = make(top, "", "", { role: "button" });
  const turn = (label: string, transform: string) => {
    const button = make(top, "turn", "", { role: "button", "aria-label": label });
    button.innerHTML = `<svg width="16" height="16" fill="none" stroke="currentColor"><path d="${ARROW}"${transform}/></svg>`;
    return button;
  };
  const [before, after] = [turn("Show previous month", ""), turn("Show next month", ` transform="rotate(180 8 8)"`)];
  const days = make(view, "days", "", { role: "grid" });
  const head = make(days, "row");
  if (weeks) make(head, "week weekday", "Week");
  for (let index = 0; index < 7; index++) make(head, "weekday", narrow.format((3 + first + index) * DAY));
  const rows = Array.from({ length: 6 }, () => {
    const row = make(days, "row", "", { role: "row" });
    const week = weeks ? make(row, "week", "", { role: "gridcell" }) : null;
    return { week, cells: Array.from({ length: 7 }, () => make(row, "day", "", { role: "gridcell" })) };
  });
  const values = new Map<Element, number>();
  const now = () => timed ? dayOf(today("date")) + picker.at - dayOf(picker.at) : today(input.type);
  const below = buttons(view, picker, weeks ? "This week" : "Today", now, !timed);
  const list = make(box, "");
  const { draw: drawYears, click: clickYears } = yearList(list, picker, () => month, value => {
    const start = Date.UTC(1970, value, 1);
    return addMonths(start, 1) > picker.least && start <= picker.most;
  }, value => { month = value; choosing(false); draw(); });
  const choosing = (years: boolean) => {
    view.hidden = years;
    list.hidden = !years;
    if (years) drawYears();
    placeAgain(input);
  };

  const draw = () => {
    title.textContent = `${language.months[(month % 12 + 12) % 12]} ${1970 + Math.floor(month / 12)}`;
    const start = Date.UTC(1970, month, 1);
    look(before, "turn" + (start > picker.least ? "" : " no"));
    look(after, "turn" + (Date.UTC(1970, month + 1, 1) <= picker.most ? "" : " no"));
    values.clear();
    const marked = timed ? dayOf(picker.at) : picker.at;
    let day = start - daysIntoWeek(start, first) * DAY;
    const mark = (element: HTMLElement, name: string, value: number, label: string) => {
      const on = value === marked;
      look(element, name + (on ? " on at" : "") + (picker.allowed(value) ? "" : " no"));
      element.setAttribute("aria-selected", String(on));
      element.setAttribute("aria-label", label);
      values.set(element, value);
    };
    for (const { week, cells } of rows) {
      if (week !== null) {
        // The week of the row is that of its Monday.
        const monday = day + daysToMonday * DAY;
        const number = splitDate("week", monday).week!;
        week.textContent = language.format(number, 1);
        mark(week, "week", monday, `Week ${language.format(number, 2)}, ${splitDate("week", monday).year}, starting on ${dayNames.format(monday)}`);
      }
      for (const cell of cells) {
        const text = language.format(new Date(day).getUTCDate(), 1);
        if (cell.textContent !== text) cell.textContent = text;
        mark(cell, monthNumber(day) === month ? "day" : "day other", weeks ? day - daysIntoWeek(day, 1) * DAY : day, dayNames.format(day));
        day += DAY;
      }
    }
    below.draw();
  };
  /** The month in which a value is. A week that lies in two stays in the one that is shown. */
  const monthOf = (value: number) => {
    const [from, to] = [monthNumber(value), monthNumber(value + (weeks ? 6 * DAY : 0))];
    return month === to ? to : from;
  };
  const go = (value: number, time: number) => {
    picker.pick(timed ? value + picker.at - dayOf(picker.at) : value, time);
    draw();
  };
  choosing(false);
  month = monthNumber(picker.at + (weeks ? 3 * DAY : 0));
  let drawn = NaN;
  return {
    draw() {
      if (picker.at !== drawn) month = monthOf(drawn = picker.at);
      draw();
    },
    key({ key }, time) {
      if (view.hidden || impossible(picker)) return;
      const current = timed ? dayOf(picker.at) : picker.at;
      const unit = weeks ? 7 : 1;
      const move: Record<string, number> = { ArrowLeft: -unit, ArrowRight: unit, ArrowUp: -7, ArrowDown: 7 };
      const whole = (value: number) => weeks ? value - daysIntoWeek(value, 1) * DAY : value;
      let next = current, page = month;
      if (Object.hasOwn(move, key)) {
        next = nextAllowed(picker, next + move[key] * DAY, Math.sign(move[key]) * unit * DAY);
        page = monthOf(next);
      } else if (key === "PageUp" || key === "PageDown") {
        // As in Chromium, an input with a `min` does not turn its pages by these.
        if (picker.least === -Infinity) {
          page += key === "PageUp" ? -1 : 1;
          // The same day of the month, or the same Monday.
          const count = Math.ceil(new Date(current).getUTCDate() / (weeks ? 7 : 1));
          const from = Date.UTC(1970, page, 1);
          const most = weeks ? Math.floor((addMonths(from, 1) - DAY - nextMonday(from)) / (7 * DAY)) + 1 : new Date(addMonths(from, 1) - DAY).getUTCDate();
          next = picker.nearest((weeks ? nextMonday(from) : from) + (Math.min(count, most) - 1) * unit * DAY);
        }
      } else if (key === "Home" || key === "End") {
        const edge = (of: number) => whole(key === "Home" ? Date.UTC(1970, of, 1) : Date.UTC(1970, of + 1, 0));
        // From the edge of a month it goes on to that of the next.
        if (edge(page) === current) page += key === "Home" ? -1 : 1;
        next = picker.nearest(edge(page));
      } else return;
      if (weeks && key === "PageDown" && next > picker.most) page = monthOf(next = dayOf(picker.last));
      if (picker.allowed(next)) month = page;
      else next = current;
      drawn = timed ? next + picker.at - dayOf(picker.at) : next;
      go(next, time);
    },
    click(chain, time) {
      if (view.hidden) { clickYears(chain, time); return; }
      if (below.click(chain, time)) { draw(); return; }
      const by = chain.includes(before) ? -1 : chain.includes(after) ? 1 : 0;
      if (by !== 0) {
        if (by < 0 ? Date.UTC(1970, month, 1) > picker.least : Date.UTC(1970, month + 1, 1) <= picker.most) month += by;
        draw();
      } else if (chain.includes(title)) choosing(true);
      else {
        const cell = chain.find(element => values.has(element));
        if (cell === undefined || !picker.allowed(values.get(cell)!)) return;
        go(values.get(cell)!, time);
        if (!timed) closePopup(input, time);
      }
    },
    stops: [days, ...below.stops, title, before, after],
  };
}

function monthPicker(box: HTMLElement, picker: Picker): Piece {
  const { input } = picker;
  const pick = (month: number, time: number) => picker.pick(month, time);
  const list = yearList(box, picker, () => picker.at, picker.allowed, (month, time) => {
    pick(month, time);
    closePopup(input, time);
  });
  const below = buttons(box, picker, "This month", () => today("month"), true);
  return {
    draw() { list.draw(); below.draw(); },
    key({ key }, time) {
      const year = Math.floor(picker.at / 12) * 12;
      const to = ({
        ArrowLeft: picker.at - 1, ArrowRight: picker.at + 1, ArrowUp: picker.at - 4, ArrowDown: picker.at + 4,
        PageUp: picker.at - 12, PageDown: picker.at + 12, Home: picker.at === year ? year - 12 : year, End: picker.at === year + 11 ? year + 23 : year + 11,
      } as Record<string, number>)[key];
      if (to === undefined || impossible(picker)) return;
      const next = nextAllowed(picker, to, Math.sign(to - picker.at));
      pick(picker.allowed(next) ? next : picker.at, time);
      list.draw();
    },
    click(chain, time) { if (!below.click(chain, time)) list.click(chain, time); },
    stops: [box, ...below.stops],
  };
}

/** A column for each part of the time, with the one that is set at the top. */
function clock(box: HTMLElement, picker: Picker, beside: boolean): Piece {
  const { input, language } = picker;
  const attribute = (name: string) => input.getAttribute(name);
  const { step, base } = stepsOf(input.type, { step: attribute("step"), min: attribute("min"), value: attribute("value") }) ?? { step: 60_000, base: 0 };
  const halved = language.cycle === "h12";
  /** What of the time a column sets, and how often it comes around. */
  const spans: Partial<Record<PartName, readonly [unit: number, of: number]>> = {
    hour: [3_600_000, halved ? DAY / 2 : DAY], minute: [60_000, 3_600_000], second: [1000, 60_000], millisecond: [1, 1000], ampm: [DAY / 2, DAY],
  };
  const labels: Partial<Record<PartName, string>> = { hour: "Hours", minute: "Minutes", second: "Seconds", millisecond: "Milliseconds", ampm: "AM/PM" };
  const partOf = ({ unit, of }: { unit: number; of: number }) => Math.floor(((picker.at % of) + of) % of / unit);
  const holder = make(box, beside ? "columns beside" : "columns");
  const columns = language.pattern("time", hasPart(input, "second"), hasPart(input, "millisecond")).filter((piece): piece is PartName => typeof piece === "string").map(name => {
    const [unit, of] = spans[name]!;
    const now = partOf({ unit, of });
    const count = of / unit;
    const own = Math.abs(base) % of;
    const fits = (value: number) => name === "ampm" || value === now || (step % of === 0 ? value === Math.floor(own / unit) :
      of % step !== 0 || step % unit !== 0 || (value * unit - Math.floor(own / unit) * unit) % step === 0);
    const element = make(holder, "column", "", { role: "listbox", "aria-label": labels[name]! });
    const cells = Array.from({ length: count }, (_, index) => (now + index) % count).filter(fits).map(value => {
      const text = name === "ampm" ? language.halves[value] : language.format(name === "hour" && halved ? value || 12 : value, name === "millisecond" ? 3 : 2);
      return { value, element: make(element, "time", text, { role: "option" }) };
    });
    return { name, unit, of, element, cells };
  });
  let column = 0;
  const draw = () => {
    for (const [index, each] of columns.entries()) {
      for (const [at, { value, element }] of each.cells.entries()) {
        const on = value === partOf(each);
        look(element, "time" + (on ? " on" : "") + (on && index === column ? " at" : ""));
        element.setAttribute("aria-selected", String(on));
        if (on) (each.element as HTMLElement & { scrollTop: number }).scrollTop = at * 36;
      }
    }
  };
  const set = (each: typeof columns[number], value: number, time: number) => {
    picker.pick(picker.at + (value - partOf(each)) * each.unit, time);
    draw();
  };
  return {
    draw,
    key({ key }, time) {
      if (key === "ArrowLeft" || key === "ArrowRight") {
        column = Math.max(0, Math.min(columns.length - 1, column + (key === "ArrowRight" ? 1 : -1)));
        draw();
        return;
      }
      const each = columns[column];
      // The keys go by the order of the values, not from the one at the top.
      const last = (value: number) => halved && each.unit === 3_600_000 && value === 0 ? 12 : value;
      const values = each.cells.map(cell => cell.value).sort((a, b) => last(a) - last(b));
      const at = values.indexOf(partOf(each));
      // As in Chromium, Up does not go back from the other half of the day.
      if (key === "ArrowUp" && each.name === "ampm" && partOf(each) !== each.cells[0].value) return;
      const next = ({ ArrowUp: values.at(at - 1), ArrowDown: values[(at + 1) % values.length], Home: values[0], End: values.at(-1) } as Record<string, number | undefined>)[key];
      if (next !== undefined && (values.length > 1 || !picker.chosen)) set(each, next, time);
    },
    click(chain, time) {
      for (const [index, each] of columns.entries()) {
        const cell = each.cells.find(({ element }) => chain.includes(element));
        if (cell === undefined) continue;
        column = index;
        set(each, cell.value, time);
      }
    },
    stops: [holder],
  };
}

/** Opens the picker of a date or time input. */
export function openDatePicker(input: HTMLInputElement, time?: number): void {
  const { type } = input;
  const picker = pickerFor(input);
  const { at: marked, chosen: had } = picker;
  const empty = input.value === "" && type !== "time";
  let pieces: Piece[] = [];
  let stops: { piece: Piece; element: HTMLElement; first: boolean }[] = [];
  let at = 0;
  const draw = () => {
    for (const piece of pieces) piece.draw();
    for (const [index, { element, first }] of stops.entries()) toggleLook(element, first ? "away" : "focus", first !== (index === at));
  };
  const content: PopupContent = {
    build(box) {
      const row = make(box, "row");
      if (type === "month") pieces = [monthPicker(make(row, ""), picker)];
      else if (type === "time") pieces = [clock(row, picker, false)];
      else pieces = [calendar(make(row, ""), picker), ...type === "datetime-local" ? [clock(row, picker, true)] : []];
      stops = pieces.flatMap(piece => piece.stops.map((element, index) => ({ piece, element, first: index === 0 })));
      draw();
    },
    key(key, time) {
      const { piece, element, first } = stops[at];
      if (key.key === "Tab") {
        at = (at + (key.shiftKey ? -1 : 1) + stops.length) % stops.length;
        draw();
      } else if (key.key === "Escape") {
        // What was marked first comes back, and an empty input is empty again.
        if (picker.at === marked) { closePopup(input, time); return; }
        if (empty || type !== "datetime-local" && type !== "time" && !had) {
          writeByUser(input, "", time, false)();
          picker.at = marked;
        } else picker.pick(marked, time);
        draw();
      } else if (!first && (key.key === "Enter" || key.key === " ")) {
        piece.click([element], time);
        draw();
      } else if (key.key === "Enter") {
        if (!impossible(picker)) picker.pick(picker.at, time);
        else if (type === "datetime-local") writeByUser(input, "", time, false)();
        closePopup(input, time);
      } else if (first) piece.key(key, time);
    },
    click(chain, time) {
      for (const piece of pieces) piece.click(chain, time);
      draw();
    },
  };
  openPopup(input, content, time);
}
