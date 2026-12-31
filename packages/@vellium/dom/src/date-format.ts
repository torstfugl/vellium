// SPDX-License-Identifier: MIT
// How a language writes dates and times: the order of the fields, what stands
// between them, and names and digits. The data is that of the engine's ICU.

import { pad, weekOf } from "./input-values.js";

export type PartName = "year" | "month" | "week" | "day" | "hour" | "minute" | "second" | "millisecond" | "ampm";
/** A date or time taken apart. Months and weeks count from 1, and hours go from 0 to 23. */
export type DateParts = Partial<Record<PartName, number>>;
/** The fields of a type in their order, with the text between them. */
export type Pattern = readonly (PartName | { text: string })[];

export function splitDate(type: string, value: number): DateParts {
  if (type === "month") return { year: 1970 + Math.floor(value / 12), month: ((value % 12) + 12) % 12 + 1 };
  if (type === "week") {
    const [year, week] = weekOf(value);
    return { year, week };
  }
  const date = new Date(value);
  const days = { year: date.getUTCFullYear(), month: date.getUTCMonth() + 1, day: date.getUTCDate() };
  if (type === "date") return days;
  const time = { hour: date.getUTCHours(), minute: date.getUTCMinutes(), second: date.getUTCSeconds(), millisecond: date.getUTCMilliseconds() };
  return type === "time" ? time : { ...days, ...time };
}

/** The text of a type for its parts, which need not be a valid one, or nothing if a part is missing. */
export function joinDate(type: string, { year, month, week, day, hour, minute, second, millisecond }: DateParts): string {
  const date = year === undefined ? undefined :
    type === "week" ? week && `${pad(year, 4)}-W${pad(week)}` : month === undefined ? undefined : `${pad(year, 4)}-${pad(month)}`;
  if (type === "week" || type === "month") return date || "";
  const days = date && day !== undefined ? `${date}-${pad(day)}` : "";
  if (type === "date") return days;
  const time = hour === undefined || minute === undefined ? "" : `${pad(hour)}:${pad(minute)}` +
    (second === undefined && millisecond === undefined ? "" : ":" + pad(second ?? 0)) + (millisecond === undefined ? "" : "." + pad(millisecond, 3));
  return type === "time" ? time : days && time && `${days}T${time}`;
}

export type Language = {
  /**
   * The fields of a type, with seconds and parts of them only where they count. Chromium has
   * nothing but a space between a date and a time on Windows.
   */
  pattern(type: string, seconds: boolean, milliseconds: boolean, windows?: boolean): Pattern;
  /** Of the hours: `h12`, `h23` or their rare kin. */
  cycle: string;
  months: readonly string[];
  shortMonths: readonly string[];
  halves: readonly [string, string];
  format(value: number, length: number): string;
  /** The digit that a key types, or -1. */
  digit(text: string): number;
};
/** The language of the page's controls, which is that of its window. */
export function languageTag(node: { ownerDocument: { defaultView: unknown } }): string {
  return (node.ownerDocument.defaultView as { navigator?: { language?: string } } | null)?.navigator?.language ?? "en-US";
}

const names: Record<string, PartName> = { year: "year", month: "month", day: "day", hour: "hour", minute: "minute", second: "second", dayPeriod: "ampm" };
const languages = new Map<string, Language>();
const HOUR = 3_600_000;
const weekPattern: Pattern = [{ text: "Week " }, "week", { text: ", " }, "year"];

/** What a language has. One without data gets that of English from the engine. */
export function languageOf(tag: string): Language {
  let language = languages.get(tag);
  if (language !== undefined) return language;
  const make = (options: Intl.DateTimeFormatOptions) => new Intl.DateTimeFormat(tag, { timeZone: "UTC", calendar: "gregory", ...options });
  const patterns = new Map<string, Pattern>();
  const half = (hour: number) => make({ hour: "numeric", hour12: true }).formatToParts(hour * HOUR).find(part => part.type === "dayPeriod")?.value ?? (hour < 12 ? "AM" : "PM");
  const months = (month: "long" | "short") => {
    const format = make({ month });
    return [...Array(12).keys()].map(index => format.format(Date.UTC(1970, index, 1)));
  };
  const numbers = new Intl.NumberFormat(tag, { useGrouping: false });
  const digits = [...Array(10).keys()].map(digit => numbers.format(digit));
  language = {
    pattern(type, seconds, milliseconds, windows = false) {
      if (type === "week") return weekPattern;
      const key = [type, seconds, milliseconds, windows].join();
      let pattern = patterns.get(key);
      if (pattern === undefined && windows && type === "datetime-local") {
        pattern = [...this.pattern("date", false, false), { text: " " }, ...this.pattern("time", seconds, milliseconds)];
        patterns.set(key, pattern);
      }
      if (pattern === undefined) {
        const format = make({
          ...type === "time" ? {} : type === "month" ? { year: "numeric", month: "long" } : { year: "numeric", month: "2-digit", day: "2-digit" },
          ...type === "time" || type === "datetime-local" ? { hour: "2-digit", minute: "2-digit", ...seconds ? { second: "2-digit" } : {} } : {},
        });
        pattern = format.formatToParts(13 * HOUR).flatMap(({ type, value }): Pattern => type === "era" ? [] :
          type === "second" && milliseconds ? ["second", { text: "." }, "millisecond"] : [names[type] ?? { text: value }]);
        patterns.set(key, pattern);
      }
      return pattern;
    },
    cycle: make({ hour: "2-digit" }).resolvedOptions().hourCycle ?? "h23",
    months: months("long"), shortMonths: months("short"),
    halves: [half(1), half(13)],
    format: (value, length) => pad(value, length).replace(/\d/g, digit => digits[Number(digit)]),
    digit: text => /^\d$/.test(text) ? Number(text) : digits.indexOf(text),
  };
  languages.set(tag, language);
  return language;
}

/** How many days lie between a date and the first day of its week. */
export function daysIntoWeek(value: number, first: number): number { return (new Date(value).getUTCDay() - first + 7) % 7; }
/** The day that weeks start with, from 0 for a Sunday. */
export function firstWeekday(tag: string): number {
  const locale = new Intl.Locale(tag) as Intl.Locale & { getWeekInfo?(): { firstDay: number }; weekInfo?: { firstDay: number } };
  return ((locale.getWeekInfo?.() ?? locale.weekInfo)?.firstDay ?? 7) % 7;
}
