// SPDX-License-Identifier: MIT
// What the text of date, time and number fields stands for: a whole number of
// milliseconds or months, or a decimal number.

/** How a type turns its text into a number, and its steps. */
type Kind = {
  /** The number for a valid text. */
  parse(text: string): number | null;
  /** The text of a number, with seconds or milliseconds if the step has them. */
  format(value: number, step?: number): string;
  /** What `step=1` is worth. */
  scale: number;
  /** Without a `step` attribute. */
  step: number;
  base: number;
  /** What a message calls the value. */
  describe(value: number, step?: number): string;
};

export const DAY = 86_400_000;
export const pad = (value: number, length = 2) => String(value).padStart(length, "0");
/** The last day that a Date can hold. */
const LATEST = 8.64e15;

function utc(year: number, month: number, day: number): number | null {
  const date = new Date(0);
  date.setUTCFullYear(year, month - 1, day);
  return year >= 1 && date.getUTCMonth() === month - 1 && date.getUTCDate() === day && date.getTime() <= LATEST ? date.getTime() : null;
}

function parseDate(text: string): number | null {
  const match = /^(\d{4,})-(\d\d)-(\d\d)$/.exec(text);
  return match === null ? null : utc(Number(match[1]), Number(match[2]), Number(match[3]));
}
function formatDate(value: number): string {
  const date = new Date(value);
  return `${pad(date.getUTCFullYear(), 4)}-${pad(date.getUTCMonth() + 1)}-${pad(date.getUTCDate())}`;
}

function parseTime(text: string): number | null {
  const match = /^([01]\d|2[0-3]):([0-5]\d)(?::([0-5]\d)(?:\.(\d{1,3}))?)?$/.exec(text);
  if (match === null) return null;
  const [, hours, minutes, seconds = "0", part = "0"] = match;
  return (Number(hours) * 60 + Number(minutes)) * 60_000 + Number(seconds) * 1000 + Number(part.padEnd(3, "0"));
}
const inDay = (value: number) => ((value % DAY) + DAY) % DAY;
/** The minutes, and what is needed after them. */
function afterHours(value: number, step = 60_000): string {
  const [seconds, part] = [Math.floor(value / 1000) % 60, value % 1000];
  return `:${pad(Math.floor(value / 60_000) % 60)}` + (seconds || part || step % 60_000 ? ":" + pad(seconds) : "") +
    (part || step % 1000 ? "." + pad(part, 3) : "");
}
function formatTime(value: number, step?: number): string {
  value = inDay(value);
  return pad(Math.floor(value / 3_600_000)) + afterHours(value, step);
}

/** The Monday of the first week of a year: that of the 4th of January. */
function firstWeek(year: number): number {
  const fourth = utc(year, 1, 4)!;
  return fourth - ((new Date(fourth).getUTCDay() + 6) % 7) * DAY;
}
export function weekOf(value: number): [year: number, week: number] {
  // A week belongs to the year of its Thursday.
  const year = new Date(value + (3 - (new Date(value).getUTCDay() + 6) % 7) * DAY).getUTCFullYear();
  return [year, Math.floor((value - firstWeek(year)) / (7 * DAY)) + 1];
}
function parseWeek(text: string): number | null {
  const match = /^(\d{4,})-W(\d\d)$/.exec(text);
  if (match === null) return null;
  const [year, week] = [Number(match[1]), Number(match[2])];
  if (year < 1 || week < 1 || utc(year, 1, 4) === null) return null;
  const value = firstWeek(year) + (week - 1) * 7 * DAY;
  return weekOf(value)[0] === year && value <= LATEST ? value : null;
}

function parseMonth(text: string): number | null {
  const match = /^(\d{4,})-(\d\d)$/.exec(text);
  if (match === null || utc(Number(match[1]), Number(match[2]), 1) === null) return null;
  return (Number(match[1]) - 1970) * 12 + Number(match[2]) - 1;
}

function parseLocal(text: string): number | null {
  const [date, time, ...rest] = text.split(/[T ]/);
  if (time === undefined || rest.length !== 0) return null;
  const [day, moment] = [parseDate(date), parseTime(time)];
  return day === null || moment === null ? null : day + moment;
}

const localized = (options: Intl.DateTimeFormatOptions) => {
  let format: Intl.DateTimeFormat | undefined;
  return (value: number) => (format ??= new Intl.DateTimeFormat("en-US", { timeZone: "UTC", ...options })).formatToParts(value)
    .map(part => part.type === "year" ? part.value.padStart(4, "0") : part.value).join("");
};
const day = localized({ year: "numeric", month: "2-digit", day: "2-digit" });
const month = localized({ year: "numeric", month: "long" });
function clock(value: number, step?: number): string {
  value = inDay(value);
  const hours = Math.floor(value / 3_600_000);
  return `${hours % 12 || 12}` + afterHours(value, step === undefined ? step : Math.ceil(step / 1000) * 1000) + (hours < 12 ? "\u202fAM" : "\u202fPM");
}

const kinds: Record<string, Kind> = {
  date: { parse: parseDate, format: formatDate, scale: DAY, step: 1, base: 0, describe: day },
  month: {
    parse: parseMonth, format: value => formatDate(Date.UTC(1970, value, 1)).slice(0, -3), scale: 1, step: 1, base: 0,
    describe: value => month(Date.UTC(1970, value, 1)),
  },
  week: {
    parse: parseWeek, format: value => { const [year, week] = weekOf(value); return `${pad(year, 4)}-W${pad(week)}`; },
    scale: 7 * DAY, step: 1, base: -3 * DAY, describe: value => { const [year, week] = weekOf(value); return `Week ${pad(week)}, ${pad(year, 4)}`; },
  },
  time: { parse: parseTime, format: formatTime, scale: 1000, step: 60, base: 0, describe: clock },
  "datetime-local": {
    parse: parseLocal, format: (value, step) => `${formatDate(value)}T${formatTime(value, step)}`, scale: 1000, step: 60, base: 0,
    describe: (value, step) => `${day(value)}, ${clock(value, step)}`,
  },
};

export function parseNumber(text: string | null): number | null {
  if (text === null || !/^-?(?:\d+(?:\.\d+)?|\.\d+)(?:[eE][+-]?\d+)?$/.test(text)) return null;
  const number = Number(text);
  return Number.isFinite(number) ? number : null;
}

/** The text of a date or time field, or nothing if it is not one of its type. */
export function sanitizeDate(type: string, text: string): string | undefined {
  if (!Object.hasOwn(kinds, type)) return undefined;
  const value = kinds[type].parse(text);
  return value === null ? "" : type === "datetime-local" ? kinds[type].format(value).replace(/(\.\d*?)0+$/, "$1") : text;
}

export const isDateType = (type: string): boolean => Object.hasOwn(kinds, type);
export const isNumeric = (type: string): boolean => type === "number" || type === "range" || isDateType(type);

/** The number of a text of the type, or null. */
export function toNumber(type: string, text: string | null): number | null {
  if (text === null) return null;
  return isDateType(type) ? kinds[type].parse(text) : parseNumber(text);
}
export function toText(type: string, value: number, steps: Steps | null = null): string {
  return isDateType(type) ? kinds[type].format(value, steps?.step) : String(value);
}
/** What a message calls a value of the type. */
export function describe(type: string, value: number, steps: Steps | null = null): string {
  return isDateType(type) ? kinds[type].describe(value, steps?.step) : String(value);
}

type Steps = { base: number; step: number };
type Attributes = { step: string | null; min: string | null; value: string | null };

/** The step of a field and where it counts from, or null if any value will do. */
export function stepsOf(type: string, { step, min, value }: Attributes): Steps | null {
  if (step?.toLowerCase() === "any") return null;
  const kind = isDateType(type) ? kinds[type] : { scale: 1, step: 1, base: 0 };
  let given = parseNumber(step);
  if (given === null || given <= 0) given = kind.step;
  // Days, weeks and months are whole, and a time has no less than a millisecond.
  const clocked = type === "time" || type === "datetime-local";
  if (isDateType(type) && !clocked) given = Math.max(1, Math.round(given));
  const size = given * kind.scale;
  return {
    step: clocked ? Math.max(1, Math.round(size)) : size,
    base: toNumber(type, min) ?? toNumber(type, value) ?? kind.base,
  };
}

/** The exact value of a number in units of 10 to the power of -`places`. */
function scaled(value: number, places: number): bigint {
  const [digits, exponent = "0"] = String(value).toLowerCase().split("e");
  const [whole, part = ""] = digits.split(".");
  const shift = places - part.length + Number(exponent);
  return BigInt(whole + part) * 10n ** BigInt(Math.max(0, shift));
}
function placesOf(value: number): number {
  const [digits, exponent = "0"] = String(value).toLowerCase().split("e");
  return Math.max(0, (digits.split(".")[1]?.length ?? 0) - Number(exponent));
}
function unscaled(value: bigint, places: number): number { return Number(`${value}e-${places}`); }

/** The two values on the step grid around one, which are the same if it is on it. */
export function around(value: number, { base, step }: Steps): [number, number] {
  const places = Math.max(placesOf(value), placesOf(base), placesOf(step));
  const [at, from, size] = [value, base, step].map(each => scaled(each, places));
  const rest = (((at - from) % size) + size) % size;
  if (rest === 0n) return [value, value];
  return [unscaled(at - rest, places), unscaled(at - rest + size, places)];
}

/** `value` and `count` steps, without the rounding errors of adding fractions. */
export function plusSteps(value: number, step: number, count: number): number {
  const places = Math.max(placesOf(value), placesOf(step));
  return unscaled(scaled(value, places) + scaled(step, places) * BigInt(count), places);
}
