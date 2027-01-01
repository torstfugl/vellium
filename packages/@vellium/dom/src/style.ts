// SPDX-License-Identifier: MIT

import { DOMException } from "./events.js";
import { createRecords } from "./records.js";

type Declaration = { value: string; important: boolean };
export type StyleChanges = readonly (readonly [name: string, declaration: Declaration])[];
export type InlineStyle = {
  /** Tells owners apart in `written`, without keeping them alive. */
  serial?: number;
  read(): string | null;
  commit(text: string, changes: StyleChanges): void;
  computed?(property: string): string;
  specified?(name: string, value: string): string | null;
  /** The names an at-rule's block takes, in place of the properties. */
  descriptors?: ReadonlySet<string>;
};

// The properties the engine lays out and paints, which docs/support.md lists, without Firefox's aliases.
const properties = new Set(`
  align-content align-items align-self alignment-baseline all anchor-name anchor-scope animation animation-composition
  animation-delay animation-direction animation-duration animation-fill-mode animation-iteration-count
  animation-name animation-play-state animation-range animation-range-end animation-range-start animation-timeline
  animation-timing-function appearance aspect-ratio background
  background-attachment background-blend-mode background-clip background-color background-image background-origin
  background-position background-position-x background-position-y background-repeat background-size
  baseline-shift baseline-source block-size border border-block border-block-color border-block-end
  border-block-end-color border-block-end-style border-block-end-width border-block-start
  border-block-start-color border-block-start-style border-block-start-width border-block-style
  border-block-width border-bottom border-bottom-color border-bottom-left-radius border-bottom-right-radius
  border-bottom-style border-bottom-width border-collapse border-color border-end-end-radius
  border-end-start-radius border-image border-image-outset border-image-repeat border-image-slice border-image-source
  border-image-width border-inline border-inline-color
  border-inline-end border-inline-end-color border-inline-end-style border-inline-end-width
  border-inline-start border-inline-start-color border-inline-start-style border-inline-start-width
  border-inline-style border-inline-width border-left border-left-color border-left-style border-left-width
  border-radius border-right border-right-color border-right-style border-right-width border-spacing
  border-start-end-radius border-start-start-radius border-style border-top border-top-color
  border-top-left-radius border-top-right-radius border-top-style border-top-width border-width bottom
  box-decoration-break box-shadow box-sizing caption-side caret-color clear clip clip-path clip-rule color
  color-interpolation-filters color-scheme column-gap contain container container-name container-type content cursor cx cy d direction display empty-cells fill fill-opacity
  fill-rule filter flex flex-basis flex-direction flex-flow flex-grow flex-shrink flex-wrap float
  flood-color flood-opacity font
  font-family font-feature-settings font-kerning font-language-override font-optical-sizing font-size
  font-stretch font-style font-synthesis font-synthesis-position font-synthesis-small-caps
  font-synthesis-style font-synthesis-weight font-variant font-variant-alternates font-variant-caps
  font-variant-east-asian font-variant-ligatures font-variant-numeric font-variant-position
  font-variation-settings font-weight font-width gap grid grid-area grid-auto-columns grid-auto-flow
  grid-auto-rows grid-column grid-column-end grid-column-gap grid-column-start grid-gap grid-row
  grid-row-end grid-row-gap grid-row-start grid-template grid-template-areas grid-template-columns
  grid-template-rows height image-rendering inline-size inset inset-block inset-block-end inset-block-start
  inset-inline inset-inline-end inset-inline-start isolation justify-content justify-items justify-self left
  letter-spacing lighting-color line-break line-clamp line-height list-style list-style-image list-style-position
  list-style-type margin margin-block margin-block-end margin-block-start margin-bottom margin-inline
  margin-inline-end margin-inline-start margin-left margin-right margin-top
  marker marker-end marker-mid marker-start mask mask-clip mask-composite
  mask-image mask-mode mask-origin mask-position mask-repeat mask-size mask-type max-block-size max-height
  max-inline-size max-width min-block-size min-height min-inline-size min-width mix-blend-mode object-fit
  object-position opacity order outline outline-color outline-offset outline-style outline-width overlay overflow
  overflow-anchor overflow-block overflow-clip-margin overflow-inline overflow-wrap overflow-x overflow-y
  overscroll-behavior overscroll-behavior-block overscroll-behavior-inline overscroll-behavior-x
  overscroll-behavior-y padding padding-block padding-block-end padding-block-start padding-bottom
  padding-inline padding-inline-end padding-inline-start padding-left padding-right padding-top paint-order perspective
  perspective-origin place-content place-items place-self pointer-events position position-anchor position-area
  position-try position-try-fallbacks position-try-order position-visibility quotes r resize right
  rotate row-gap rx ry scale scroll-behavior scroll-timeline scroll-timeline-axis scroll-timeline-name scrollbar-color scrollbar-gutter scrollbar-width shape-margin shape-outside stop-color
  stop-opacity stroke stroke-dasharray stroke-dashoffset stroke-linecap stroke-linejoin stroke-miterlimit
  stroke-opacity stroke-width tab-size table-layout text-align text-align-last text-anchor text-decoration
  text-decoration-color text-decoration-line text-decoration-skip-ink text-decoration-style text-decoration-thickness text-indent
  text-justify text-overflow text-rendering text-shadow text-transform text-underline-offset text-wrap
  text-wrap-mode text-wrap-style timeline-scope top touch-action transform transform-box transform-origin transform-style transition
  transition-behavior transition-delay transition-duration transition-property transition-timing-function
  translate unicode-bidi user-select vector-effect vertical-align view-timeline view-timeline-axis view-timeline-inset view-timeline-name visibility white-space white-space-collapse width
  will-change word-break word-spacing word-wrap x y z-index -webkit-align-content -webkit-align-items
  -webkit-align-self -webkit-animation -webkit-animation-delay -webkit-animation-direction
  -webkit-animation-duration -webkit-animation-fill-mode -webkit-animation-iteration-count
  -webkit-animation-name -webkit-animation-play-state -webkit-animation-timing-function -webkit-appearance
  -webkit-background-clip -webkit-background-origin -webkit-background-size -webkit-border-image
  -webkit-border-bottom-left-radius -webkit-border-bottom-right-radius -webkit-border-radius
  -webkit-border-top-left-radius -webkit-border-top-right-radius -webkit-box-orient -webkit-box-shadow
  -webkit-box-sizing -webkit-clip-path -webkit-filter -webkit-flex -webkit-flex-basis -webkit-flex-direction
  -webkit-flex-flow -webkit-flex-grow -webkit-flex-shrink -webkit-flex-wrap -webkit-font-feature-settings
  -webkit-justify-content -webkit-line-clamp -webkit-mask -webkit-mask-clip -webkit-mask-composite
  -webkit-mask-image -webkit-mask-origin -webkit-mask-position -webkit-mask-position-x
  -webkit-mask-position-y -webkit-mask-repeat -webkit-mask-size -webkit-order -webkit-perspective -webkit-perspective-origin
  -webkit-text-fill-color -webkit-text-stroke -webkit-text-stroke-color -webkit-text-stroke-width
  -webkit-transform -webkit-transform-origin -webkit-transform-style -webkit-transition
  -webkit-transition-delay -webkit-transition-duration -webkit-transition-property
  -webkit-transition-timing-function -webkit-user-select
`.trim().split(/\s+/));

/** Properties the engine does not have, with the value it lays every page out by. Libraries read them unasked. */
const fixedValues: Readonly<Record<string, string>> = {
  "scroll-behavior": "auto", "text-orientation": "mixed", "writing-mode": "horizontal-tb", zoom: "1",
};

function canonical(name: string): string {
  return name.startsWith("--") ? name : name.toLowerCase();
}

const namedProperties = new Map([["cssFloat", "float"]]);

function namedProperty(name: string): string {
  const known = namedProperties.get(name);
  if (known !== undefined) return known;
  let css = name.replace(/[A-Z]/g, value => "-" + value.toLowerCase());
  if (css.startsWith("webkit-") || css.startsWith("ms-")) css = "-" + css;
  if (namedProperties.size < 1024) namedProperties.set(name, css);
  return css;
}

function supported(name: string, { descriptors, computed }: InlineStyle): boolean {
  if (computed !== undefined && Object.hasOwn(fixedValues, name)) return true;
  return descriptors?.has(name) ?? (properties.has(name) || /^--[\w-]+$/.test(name) || /^--[\w\p{L}-]+$/u.test(name));
}

/** Separators inside strings and CSS functions belong to their token. */
function* declarations(text: string): IterableIterator<string> {
  let start = 0;
  let depth = 0;
  let quote = "";
  for (let index = 0; index < text.length; index++) {
    const value = text[index];
    if (value === "\\") index++;
    else if (quote !== "") {
      if (value === quote) quote = "";
    } else if (value === '"' || value === "'") quote = value;
    else if (value === "(" || value === "[" || value === "{") depth++;
    else if (value === ")" || value === "]" || value === "}") depth--;
    else if (value === ";" && depth === 0) {
      yield text.slice(start, index);
      start = index + 1;
    }
  }
  if (quote === "" && depth === 0) yield text.slice(start);
}

const sides = ["top", "right", "bottom", "left"], ends = ["block", "inline"].flatMap(axis => [`${axis}-start`, `${axis}-end`]), lines = ["width", "style", "color"];
const each = (names: readonly string[], make: (name: string) => string) => names.map(make);
const inEach = (prefix: string, names: string) => names.split(" ").map(name => `${prefix}-${name}`);
/** What each shorthand sets, with the shorthands in it. */
const shorthands = new Map<string, readonly string[]>(Object.entries({
  "animation-range": inEach("animation-range", "start end"),
  animation: inEach("animation", "delay direction duration fill-mode iteration-count name play-state range timeline timing-function"),
  "background-position": inEach("background-position", "x y"), background: inEach("background", "attachment clip color image origin position repeat size"),
  "border-image": inEach("border-image", "outset repeat slice source width"),
  ...Object.fromEntries(["block", "inline"].flatMap(axis => [
    ...lines.map(line => [`border-${axis}-${line}`, [`border-${axis}-start-${line}`, `border-${axis}-end-${line}`]]), [`border-${axis}`, inEach(`border-${axis}`, "start end")],
  ])),
  ...Object.fromEntries([...sides, ...ends].map(side => [`border-${side}`, each(lines, line => `border-${side}-${line}`)])),
  ...Object.fromEntries(lines.map(line => [`border-${line}`, each(sides, side => `border-${side}-${line}`)])),
  border: [...sides, ...lines, "image"].map(part => `border-${part}`),
  "border-radius": inEach("border", "top-left-radius top-right-radius bottom-right-radius bottom-left-radius"),
  ...Object.fromEntries(["margin", "padding", "inset"].flatMap(box => [
    ...["block", "inline"].map(axis => [`${box}-${axis}`, inEach(`${box}-${axis}`, "start end")]),
    [box, each(sides, side => box === "inset" ? side : `${box}-${side}`)],
  ])),
  "column-rule": inEach("column-rule", "width style color"), columns: ["column-count", "column-width"], container: ["container-name", "container-type"],
  flex: inEach("flex", "grow shrink basis"), "flex-flow": ["flex-direction", "flex-wrap"],
  "font-variant": inEach("font-variant", "alternates caps east-asian emoji ligatures numeric position"),
  font: ["line-height", ...inEach("font", "family feature-settings kerning optical-sizing size size-adjust stretch style variant variation-settings weight")],
  gap: ["row-gap", "column-gap"], "grid-row": inEach("grid-row", "start end"), "grid-column": inEach("grid-column", "start end"), "grid-area": ["grid-row", "grid-column"],
  "grid-template": inEach("grid-template", "areas columns rows"), grid: ["grid-template", ...inEach("grid-auto", "columns flow rows")],
  "list-style": inEach("list-style", "image position type"), mask: inEach("mask", "clip composite image mode origin position repeat size"), "mask-position": inEach("mask-position", "x y"),
  offset: inEach("offset", "anchor distance path position rotate"), outline: inEach("outline", "color style width"), overflow: ["overflow-x", "overflow-y"],
  "overscroll-behavior": inEach("overscroll-behavior", "x y"), "place-content": ["align-content", "justify-content"], "place-items": ["align-items", "justify-items"],
  "place-self": ["align-self", "justify-self"], "position-try": inEach("position-try", "fallbacks order"), "scroll-timeline": inEach("scroll-timeline", "axis name"),
  "text-decoration": inEach("text-decoration", "color line style thickness"), "text-wrap": inEach("text-wrap", "mode style"),
  transition: inEach("transition", "behavior delay duration property timing-function"), "view-timeline": inEach("view-timeline", "axis inset name"),
  "white-space": ["text-wrap-mode", "white-space-collapse"],
}));
for (const [shorthand, direct] of shorthands) {
  const inside = [...direct];
  for (const name of inside) inside.push(...shorthands.get(name) ?? []);
  shorthands.set(shorthand, inside);
}
/** What a declaration takes out, and the ones that it has to come after to count. */
type Related = { inside: ReadonlySet<string>; rivals: Set<string> };
const related = new Map<string, Related>();
function relatedTo(name: string): Related {
  let known = related.get(name);
  if (known === undefined) related.set(name, known = { inside: new Set(shorthands.get(name)), rivals: new Set() });
  return known;
}
for (const [shorthand, inside] of shorthands) {
  const { rivals } = relatedTo(shorthand);
  for (const name of inside) relatedTo(name).rivals.add(shorthand);
  // As `border-color` and `border-top` share a color.
  for (const [other, its] of shorthands) if (other !== shorthand && !inside.includes(other) && its.some(name => inside.includes(name))) rivals.add(other);
}
// The sides of these boxes have names by the flow of the text too, as `margin-left` and `margin-inline`.
for (const box of ["margin", "padding", "inset", "border"]) {
  const names = [...properties].filter(name => box === "inset" && sides.includes(name) || name === box || name.startsWith(`${box}-`) && !/^border-(?:collapse|spacing|image)/.test(name));
  const [flowing, others] = [true, false].map(flows => names.filter(name => /-(?:block|inline|start|end)\b/.test(name) === flows));
  for (const a of flowing) for (const b of others) {
    relatedTo(a).rivals.add(b);
    relatedTo(b).rivals.add(a);
  }
}

/** Takes out what a shorthand sets, apart from what is important unless it is so too. */
function takeInside(values: Map<string, Declaration>, name: string, important: boolean): boolean {
  const inside = related.get(name)?.inside;
  if (inside === undefined || inside.size === 0) return false;
  let changes = false;
  // Most elements declare little.
  for (const [other, declared] of values) if (inside.has(other) && (important || !declared.important)) changes = values.delete(other);
  return changes;
}
/** Whether one that sets the property too comes after it. */
function isCovered(values: ReadonlyMap<string, Declaration>, name: string): boolean {
  const rivals = related.get(name)?.rivals;
  if (rivals === undefined || values.size < 2) return false;
  let isAfter = false;
  for (const other of values.keys()) {
    if (other === name) isAfter = true;
    else if (isAfter && rivals.has(other)) return true;
  }
  return false;
}

/** What the engine spells and checks. */
const engineSpecified = new Set([
  "scrollbar-width", "scrollbar-gutter", "scrollbar-color", "animation-range", "animation-range-end", "animation-range-start", "animation-timeline",
  "scroll-timeline", "scroll-timeline-axis", "scroll-timeline-name", "timeline-scope", "view-timeline", "view-timeline-axis", "view-timeline-inset",
  "view-timeline-name",
]);

function specified(owner: InlineStyle, name: string, value: string): string | null {
  return owner.specified && engineSpecified.has(name) ? owner.specified(name, value) : value;
}

function parse(owner: InlineStyle, text: string | null = owner.read()): Map<string, Declaration> {
  const result = new Map<string, Declaration>();
  if (!text) return result;
  // Without any of these, every semicolon ends a declaration and none has a priority.
  if (!/["'\\()[\]{}/!]/.test(text)) {
    for (const declaration of text.split(";")) {
      const colon = declaration.indexOf(":");
      if (colon < 0) continue;
      const name = canonical(declaration.slice(0, colon).trim());
      const value = supported(name, owner) ? specified(owner, name, declaration.slice(colon + 1).trim()) : null;
      if (!value) continue;
      // The last one counts, also over others that are for the same.
      result.delete(name);
      takeInside(result, name, false);
      result.set(name, { value, important: false });
    }
    return result;
  }
  for (const declaration of declarations(text.replace(/\/\*[\s\S]*?\*\//g, ""))) {
    const colon = declaration.indexOf(":");
    if (colon < 0) continue;
    const name = canonical(declaration.slice(0, colon).trim());
    if (!supported(name, owner)) continue;
    const raw = declaration.slice(colon + 1).trim();
    const important = /!\s*important\s*$/i.exec(raw);
    const value = specified(owner, name, raw.slice(0, important?.index ?? raw.length).trim());
    if (value !== null && value !== "" && (important !== null || !result.get(name)?.important)) {
      result.delete(name);
      takeInside(result, name, important !== null);
      result.set(name, { value, important: important !== null });
    }
  }
  return result;
}

// Script sets the declarations of an element one after another. This has those
// of the last write, for the text that they were written as.
let written: { serial: number; text: string; values: Map<string, Declaration> } | undefined;
let nextSerial = 0;

/** The declarations to add one to. The caller commits them or leaves them as they are. */
function editable(owner: InlineStyle): Map<string, Declaration> {
  const text = owner.read();
  return written !== undefined && written.serial === owner.serial && written.text === text ? written.values : parse(owner, text);
}

/** Whether parsing the text that has this declaration gives the same one again. */
function survives(name: string, value: string): boolean {
  return /^[\w\s.,%#()+-]+$/.test(value) && !engineSpecified.has(name);
}

function serialize(values: ReadonlyMap<string, Declaration>): string {
  let text = "";
  for (const [name, { value, important }] of values) {
    text += `${text === "" ? "" : " "}${name}: ${value}${important ? " !important" : ""};`;
  }
  return text;
}

/** Whether a value is one declaration without a priority. */
function single(value: string): boolean {
  // Nothing in most values can end a declaration or open a function or string.
  return /^[\w\s.,%#+-]+$/.test(value) || !/!\s*important\s*$/i.test(value) && [...declarations(value)].length === 1;
}

const owners = createRecords<CSSStyleDeclaration, InlineStyle>();
const propertyNames = [...properties].sort();

function writable(style: CSSStyleDeclaration): InlineStyle {
  const owner = owners.get(style)!;
  if (owner.computed !== undefined) {
    throw new DOMException("Computed styles are read-only", "NoModificationAllowedError");
  }
  return owner;
}

export function computedStyle(read: (name: string) => string): CSSStyleDeclaration {
  return new CSSStyleDeclaration({ read: () => null, computed: read, commit() {} });
}

export class CSSStyleDeclaration {
  readonly [index: number]: string;
  readonly #owner: InlineStyle;

  // One handler serves every declaration. A page can hold thousands.
  static readonly #handler: ProxyHandler<CSSStyleDeclaration> = {
    get(target, key, receiver) {
      if (typeof key !== "string" || Reflect.has(target, key)) return Reflect.get(target, key, receiver);
      if (/^(0|[1-9]\d*)$/.test(key)) return receiver.item(Number(key)) || undefined;
      const name = namedProperty(key);
      return supported(name, target.#owner) ? receiver.getPropertyValue(name) : undefined;
    },
    set(target, key, value, receiver) {
      if (typeof key !== "string" || Reflect.has(target, key)) return Reflect.set(target, key, value, receiver);
      const name = namedProperty(key);
      if (!supported(name, target.#owner)) return Reflect.set(target, key, value, receiver);
      receiver.setProperty(name, value === null ? "" : String(value));
      return true;
    },
    has(target, key) {
      return Reflect.has(target, key) || typeof key === "string" && supported(namedProperty(key), target.#owner);
    },
  };

  constructor(owner: InlineStyle) {
    if (owner === undefined) throw new TypeError("Illegal CSSStyleDeclaration constructor");
    this.#owner = owner;
    const proxy = new Proxy(this, CSSStyleDeclaration.#handler);
    owners.set(proxy, owner);
    return proxy;
  }

  get cssText(): string { return serialize(parse(owners.get(this)!)); }

  set cssText(value: string) {
    const owner = writable(this);
    const next = parse(owner, String(value));
    // First, as one of these can be the shorthand of one that comes.
    const gone = [...parse(owner).keys()].filter(key => !next.has(key));
    owner.commit(serialize(next), [...gone.map(key => [key, { value: "", important: false }] as const), ...next]);
  }

  get length(): number {
    const owner = owners.get(this)!;
    return owner.computed === undefined ? parse(owner).size : propertyNames.length;
  }
  item(index: number): string {
    const owner = owners.get(this)!;
    return (owner.computed === undefined ? [...parse(owner).keys()] : propertyNames)[index >>> 0] ?? "";
  }
  getPropertyValue(name: string): string {
    const owner = owners.get(this)!;
    name = canonical(String(name));
    if (owner.computed !== undefined) return owner.computed(name) || (fixedValues[name] ?? "");
    return parse(owner).get(name)?.value ?? "";
  }
  *[Symbol.iterator](): IterableIterator<string> {
    for (let index = 0; index < this.length; index++) yield this.item(index);
  }
  getPropertyPriority(name: string): string { return parse(owners.get(this)!).get(canonical(String(name)))?.important ? "important" : ""; }

  setProperty(name: string, value: string, priority = ""): void {
    const owner = writable(this);
    name = canonical(String(name));
    value = value === null ? "" : String(value).trim();
    priority = priority === null ? "" : String(priority).toLowerCase();
    if (!supported(name, owner)) return;
    if (value === "") {
      this.removeProperty(name);
      return;
    }
    if (priority !== "" && priority !== "important" || !single(value) || /^(?:NaN|Infinity)(?:px)?$/.test(value)) return;
    const values = editable(owner);
    const parsed = specified(owner, name, value);
    if (parsed === null) return;
    const declaration = { value: parsed, important: priority === "important" };
    const isCover = related.has(name) && (takeInside(values, name, true) || isCovered(values, name));
    if (!isCover && values.get(name)?.value === parsed && values.get(name)?.important === declaration.important) return;
    // Any other declaration is still what parsing gave. This comes last if others set the same.
    if (isCover) values.delete(name);
    values.set(name, declaration);
    const text = serialize(values);
    written = survives(name, parsed) ? { serial: owner.serial ??= nextSerial++, text, values } : undefined;
    owner.commit(text, [[name, declaration]]);
  }

  removeProperty(name: string): string {
    const owner = writable(this);
    name = canonical(String(name));
    const values = parse(owner);
    const old = values.get(name);
    if (!takeInside(values, name, true) && old === undefined) return "";
    values.delete(name);
    owner.commit(serialize(values), [[name, { value: "", important: false }]]);
    return old?.value ?? "";
  }
}
