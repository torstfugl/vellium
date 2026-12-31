// SPDX-License-Identifier: MIT

import { indexed } from "./collections.js";
import { escapeIdentifier } from "./css-identifier.js";
import type { Element } from "./document.js";
import { DOMException } from "./events.js";
import { CSSStyleDeclaration } from "./style.js";

const internal = Symbol("CSSOM constructor");
const sheets = new WeakMap<CSSStyleSheet, SheetState>();
const ruleOwners = new WeakMap<CSSRule, CSSStyleSheet | null>();
/** The rule around a rule, and null once it was taken out of it. */
const ruleParents = new WeakMap<CSSRule, CSSRule | null>();
/** The rules in the block of a rule, once script read them. */
const blocks = new WeakMap<CSSRule, { rules: CSSRule[]; list: CSSRuleList }>();

export type SheetSource = {
  read(): readonly string[];
  parse(rule: string): string | null;
  insert(index: number, rule: string): void;
  remove(index: number): void;
  /** Loads what the sheet imports, after it got another import. */
  load?(): void;
  /** What an address in the sheet is relative to. */
  base?(): string;
  /** The rules of a sheet that this one imports, and null if it did not load. */
  imported?(url: string): readonly string[] | null;
};

type SheetState = {
  owner: Element | null;
  href: string | null;
  source: SheetSource | null;
  rules?: CSSRule[];
  list?: CSSRuleList;
  disabled: boolean;
  constructed?: Constructed;
  /** The rule that imports the sheet. */
  importer?: CSSImportRule;
};

/** A constructed stylesheet's document-side hooks. */
export type Constructed = {
  /** Set while replace() runs: the sheet then refuses edits. */
  replacing: boolean;
  /** Replaces every rule with the text, which the engine parses. */
  replace(text: string): void;
  disabledChanged(): void;
  queue(task: () => void): void;
};
type SheetFactory = (sheet: CSSStyleSheet, media: string) => { source: SheetSource; constructed: Constructed };
let constructSheet: SheetFactory | undefined;

/** The document module creates constructed stylesheets in the realm's document. */
export function installConstructedSheets(factory: SheetFactory): void {
  constructSheet = factory;
}

export function isConstructed(sheet: CSSStyleSheet): boolean {
  return sheets.get(sheet)?.constructed !== undefined;
}

type SheetInit = { baseURL?: unknown; media?: unknown; disabled?: unknown };

let setText: (rule: CSSRule, text: string) => void;

export class CSSRule {
  static readonly STYLE_RULE = 1;
  static readonly CHARSET_RULE = 2;
  static readonly IMPORT_RULE = 3;
  static readonly MEDIA_RULE = 4;
  static readonly FONT_FACE_RULE = 5;
  static readonly PAGE_RULE = 6;
  static readonly KEYFRAMES_RULE = 7;
  static readonly KEYFRAME_RULE = 8;
  static readonly MARGIN_RULE = 9;
  static readonly NAMESPACE_RULE = 10;
  static readonly COUNTER_STYLE_RULE = 11;
  static readonly SUPPORTS_RULE = 12;
  static readonly FONT_FEATURE_VALUES_RULE = 14;

  #text: string;
  static { setText = (rule, text) => { rule.#text = text; }; }

  constructor(token?: symbol, owner?: CSSStyleSheet | CSSRule, text = "") {
    if (token !== internal || owner === undefined) throw new TypeError("Illegal CSSRule constructor");
    this.#text = text;
    if (owner instanceof CSSRule) ruleParents.set(this, owner);
    else ruleOwners.set(this, owner);
  }

  get cssText(): string { return this.#text; }
  set cssText(_value: string) {}
  get parentStyleSheet(): CSSStyleSheet | null { return this.parentRule?.parentStyleSheet ?? ruleOwners.get(this) ?? null; }
  get parentRule(): CSSRule | null { return ruleParents.get(this) ?? null; }
  get type(): number {
    if (this instanceof CSSNestedDeclarations) return 0;
    if (this instanceof CSSKeyframeRule) return CSSRule.KEYFRAME_RULE;
    // Stylo supplies serialized, validated text. Only identify the at-rule
    // name here to expose the CSSOM's legacy numeric constants.
    const atRule = /^@([\w-]+)/.exec(this.#text)?.[1];
    return atRule === undefined ? CSSRule.STYLE_RULE : legacyRuleTypes.get(atRule) ?? 0;
  }
}

/** Where a style rule's block starts: the first brace outside strings, brackets and escapes. */
function blockStart(text: string): number {
  return /^(?:\\[^]|"(?:\\[^]|[^"\\])*"|'(?:\\[^]|[^'\\])*'|[^{"'\\])*/.exec(text)![0].length;
}

/** What stands in the block of a rule that the engine serialized. */
function blockText(text: string): string {
  return text.slice(blockStart(text) + 1, text.lastIndexOf("}")).trim();
}

/** The declarations at the start of a style rule's block, before the rules nested in it. */
function ownDeclarations(rule: CSSStyleRule): string {
  const block = blockText(rule.cssText);
  if (!block.includes("{")) return block;
  const [first] = blockItems(block);
  return first !== undefined && !first.isRule ? first.text : "";
}

export class CSSStyleRule extends CSSRule {
  #style: CSSStyleDeclaration | undefined;

  get selectorText(): string { return this.cssText.slice(0, blockStart(this.cssText)).trim(); }
  set selectorText(value: string) { replaceRule(this, `${String(value)} ${this.cssText.slice(blockStart(this.cssText))}`); }
  get style(): CSSStyleDeclaration {
    return this.#style ??= new CSSStyleDeclaration({
      read: () => ownDeclarations(this),
      commit: text => replaceRule(this, `${this.selectorText} { ${withChildren(this, text)} }`),
    });
  }
  set style(value: string) { this.style.cssText = String(value); }
  get cssRules(): CSSRuleList { return block(this).list; }
  insertRule(rule: string, index = 0): number {
    if (arguments.length === 0) throw new TypeError("insertRule requires a rule");
    return insertInBlock(this, rule, index);
  }
  deleteRule(index: number): void {
    if (arguments.length === 0) throw new TypeError("deleteRule requires an index");
    deleteFromBlock(this, index);
  }
}

/** Declarations that follow a nested rule, or that stand alone in the block of an at-rule. */
export class CSSNestedDeclarations extends CSSRule {
  #style: CSSStyleDeclaration | undefined;

  get style(): CSSStyleDeclaration {
    return this.#style ??= new CSSStyleDeclaration({
      read: () => this.cssText,
      commit: text => {
        const parsed = editableSource(this).parse(`a { ${text} }`);
        if (parsed === null) return;
        setText(this, blockText(parsed));
        rebuildBlock(this.parentRule!);
      },
    });
  }
  set style(value: string) { this.style.cssText = String(value); }
}

const fontDescriptors = new Set(["font-family", "src", "font-style", "font-weight", "font-stretch", "font-display", "unicode-range",
  "font-variant", "font-feature-settings", "font-variation-settings", "ascent-override", "descent-override", "line-gap-override", "size-adjust"]);

export class CSSFontFaceRule extends CSSRule {
  #style: CSSStyleDeclaration | undefined;

  get style(): CSSStyleDeclaration {
    return this.#style ??= new CSSStyleDeclaration({
      descriptors: fontDescriptors,
      read: () => this.cssText.slice(blockStart(this.cssText) + 1, this.cssText.lastIndexOf("}")),
      commit: text => replaceRule(this, `@font-face { ${text} }`),
    });
  }
  set style(value: string) { this.style.cssText = String(value); }
}

type BlockItem = { text: string; isRule: boolean };

/** The rules in a block that the engine serialized, and the declarations between them. */
function blockItems(body: string): BlockItem[] {
  const found: BlockItem[] = [];
  let depth = 0, start = 0;
  for (const { 0: token, index } of body.matchAll(/\\[^]|"(?:\\[^]|[^"\\])*"|'(?:\\[^]|[^'\\])*'|[{}()[\];]/g)) {
    if (token === "{" || token === "(" || token === "[") depth++;
    else if (token === "}" || token === ")" || token === "]") depth--;
    if (depth !== 0 || token !== "}" && token !== ";") continue;
    const text = body.slice(start, index + 1).trim();
    // The value of a custom property can have braces of its own.
    if (token === "}" && /^--[\w-]*:/.test(text)) continue;
    const isRule = token === "}" || text.startsWith("@");
    const last = found.at(-1);
    if (!isRule && last !== undefined && !last.isRule) last.text += ` ${text}`;
    else found.push({ text, isRule });
    start = index + 1;
  }
  return found;
}

/** The rules in the block of a rule, as objects that stay the same. */
function block(rule: CSSRule): { rules: CSSRule[]; list: CSSRuleList } {
  let found = blocks.get(rule);
  if (found === undefined) {
    let items = blockItems(blockText(rule.cssText));
    if (rule instanceof CSSStyleRule && items[0]?.isRule === false) items = items.slice(1);
    const rules = items.map(({ text, isRule }) => isRule
      ? rule instanceof CSSKeyframesRule ? new CSSKeyframeRule(internal, rule, text) : createRule(rule, text)
      : new CSSNestedDeclarations(internal, rule, text));
    blocks.set(rule, found = { rules, list: new CSSRuleList(internal, () => rules) });
  }
  return found;
}

/** The text of a block: the rules in it after the declarations of the rule itself. */
function withChildren(rule: CSSRule, declarations: string): string {
  const rules = block(rule).rules.map(child => child.cssText);
  return (declarations === "" ? rules : [declarations, ...rules]).join(" ");
}

function insertInBlock(parent: CSSRule, rule: string, index: number): number {
  const text = String(rule);
  const offset = index >>> 0;
  const { rules } = block(parent);
  if (offset > rules.length) throw new DOMException("Rule index is out of bounds", "IndexSizeError");
  if (/^\s*@(import|namespace)\b/i.test(text)) {
    throw new DOMException("This rule cannot be in another", "HierarchyRequestError");
  }
  const serialized = editableSource(parent).parse(text);
  if (serialized === null) throw new DOMException("Expected one CSS rule", "SyntaxError");
  rules.splice(offset, 0, createRule(parent, serialized));
  rebuildBlock(parent);
  return offset;
}

function deleteFromBlock(parent: CSSRule, index: number): void {
  const offset = index >>> 0;
  const { rules } = block(parent);
  if (offset >= rules.length) throw new DOMException("Rule index is out of bounds", "IndexSizeError");
  editableSource(parent);
  const [removed] = rules.splice(offset, 1);
  ruleParents.set(removed, null);
  rebuildBlock(parent);
}

/** A rule with other rules in its block. An edit gives the rules around it new text as well. */
export class CSSGroupingRule extends CSSRule {
  get cssRules(): CSSRuleList { return block(this).list; }

  insertRule(rule: string, index = 0): number {
    if (arguments.length === 0) throw new TypeError("insertRule requires a rule");
    return insertInBlock(this, rule, index);
  }

  deleteRule(index: number): void {
    if (arguments.length === 0) throw new TypeError("deleteRule requires an index");
    deleteFromBlock(this, index);
  }
}

/** What stands between the name of an at-rule and its block or end. */
function prelude(rule: CSSRule): string {
  return rule.cssText.slice(0, blockStart(rule.cssText)).replace(/^@[\w-]+/, "").replace(/;\s*$/, "").trim();
}

export class CSSLayerBlockRule extends CSSGroupingRule {
  get name(): string { return prelude(this); }
}

export class CSSLayerStatementRule extends CSSRule {
  #names: readonly string[] | undefined;
  get nameList(): readonly string[] { return this.#names ??= Object.freeze(prelude(this).split(/\s*,\s*/)); }
}

export class CSSConditionRule extends CSSGroupingRule {
  get conditionText(): string { return prelude(this); }
}

export class CSSSupportsRule extends CSSConditionRule {}

type ContainerCondition = { readonly name: string; readonly query: string };

/** The names and queries of a container rule that the engine serialized. */
function containerConditions(text: string): ContainerCondition[] {
  const conditions: string[] = [];
  let depth = 0, start = 0;
  for (const { 0: token, index } of text.matchAll(/\\[^]|"(?:\\[^]|[^"\\])*"|'(?:\\[^]|[^'\\])*'|[()[\]{},]/g)) {
    if (token === "(" || token === "[" || token === "{") depth++;
    else if (token === ")" || token === "]" || token === "}") depth--;
    if (token !== "," || depth !== 0) continue;
    conditions.push(text.slice(start, index));
    start = index + 1;
  }
  conditions.push(text.slice(start));
  return conditions.map(condition => {
    // A name is the first word, unless that is `not` or a function such as `style(`.
    const name = /^(?!not[\s(])(?:\\[^]|[^\s()\\])+(?=\s|$)/i.exec(condition.trim())?.[0] ?? "";
    return Object.freeze({ name, query: condition.trim().slice(name.length).trim() });
  });
}

export class CSSContainerRule extends CSSConditionRule {
  #conditions: readonly ContainerCondition[] | undefined;
  get conditions(): readonly ContainerCondition[] {
    return this.#conditions ??= Object.freeze(containerConditions(prelude(this)));
  }
  /** Chromium gives neither of these for a rule with several conditions. */
  get containerName(): string { return this.conditions.length === 1 ? this.conditions[0].name : ""; }
  get containerQuery(): string { return this.conditions.length === 1 ? this.conditions[0].query : ""; }
}

export class CSSStartingStyleRule extends CSSGroupingRule {}

/** Reads a text in parentheses at the start of another, and what follows it. */
function parenthesized(text: string): [inner: string, rest: string] | null {
  if (!text.startsWith("(")) return null;
  let depth = 0;
  for (const { 0: token, index } of text.matchAll(/\\[^]|"(?:\\[^]|[^"\\])*"|'(?:\\[^]|[^'\\])*'|[()]/g)) {
    if (token === "(") depth++;
    else if (token === ")" && --depth === 0) return [text.slice(1, index).trim(), text.slice(index + 1).trim()];
  }
  return null;
}

export class CSSScopeRule extends CSSGroupingRule {
  get start(): string | null { return parenthesized(prelude(this))?.[0] ?? null; }
  get end(): string | null {
    const rest = parenthesized(prelude(this))?.[1] ?? prelude(this);
    return parenthesized(rest.replace(/^to\s*/, ""))?.[0] ?? null;
  }
}

/** The text that an identifier or a string stands for. */
function unescaped(text: string): string {
  const quoted = /^(["'])([^]*)\1$/.exec(text);
  return (quoted?.[2] ?? text).replace(/\\(?:([\da-fA-F]{1,6})\s?|([^]))/g, (_, code?: string, char?: string) =>
    code === undefined ? char! : String.fromCodePoint(parseInt(code, 16)));
}

/** The descriptors in the block of an at-rule. */
function descriptors(text: string): Map<string, string> {
  const found = new Map<string, string>();
  for (const { 1: name, 2: value } of blockText(text)
    .matchAll(/([\w-]+)\s*:\s*((?:\\[^]|"(?:\\[^]|[^"\\])*"|'(?:\\[^]|[^'\\])*'|\{[^}]*\}|[^;"'\\{])*)(?:;|$)/g)) found.set(name, value.trim());
  return found;
}

export class CSSNamespaceRule extends CSSRule {
  get prefix(): string { return unescaped(prelude(this).replace(/(?:url\()?"[^]*$/, "").trim()); }
  get namespaceURI(): string { return unescaped(/"(?:\\[^]|[^"\\])*"/.exec(prelude(this))?.[0] ?? ""); }
}

export class CSSPropertyRule extends CSSRule {
  get name(): string { return unescaped(prelude(this)); }
  get syntax(): string { return unescaped(descriptors(this.cssText).get("syntax") ?? ""); }
  get inherits(): boolean { return descriptors(this.cssText).get("inherits") === "true"; }
  get initialValue(): string | null { return descriptors(this.cssText).get("initial-value") ?? null; }
}

const counterStyleDescriptors = ["system", "symbols", "additive-symbols", "negative", "prefix", "suffix", "range", "pad",
  "speak-as", "fallback"] as const;
const counterStyleText = (name: string, set: ReadonlyMap<string, string>) =>
  `@counter-style ${name} { ${Array.from(set, ([key, value]) => `${key}: ${value};`).join(" ")} }`;

export class CSSCounterStyleRule extends CSSRule {
  declare system: string;
  declare symbols: string;
  declare additiveSymbols: string;
  declare negative: string;
  declare prefix: string;
  declare suffix: string;
  declare range: string;
  declare pad: string;
  declare speakAs: string;
  declare fallback: string;

  get name(): string { return unescaped(prelude(this)); }
  set name(value: string) { replaceRule(this, counterStyleText(escapeIdentifier(String(value)), descriptors(this.cssText))); }

  static {
    for (const name of counterStyleDescriptors) {
      Object.defineProperty(this.prototype, name.replace(/-(\w)/, (_, letter: string) => letter.toUpperCase()), {
        configurable: true,
        enumerable: true,
        get(this: CSSCounterStyleRule) { return descriptors(this.cssText).get(name) ?? ""; },
        set(this: CSSCounterStyleRule, value: unknown) {
          const all = descriptors(this.cssText);
          const text = String(value);
          // The algorithm of the rule stays, and only what it is given changes.
          if (name === "system" && text.trim().split(/\s/)[0].toLowerCase() !== (all.get(name) ?? "symbolic").split(" ")[0]) return;
          const parsed = editableSource(this).parse(counterStyleText(prelude(this), all.set(name, text)));
          if (parsed !== null && descriptors(parsed).has(name)) replaceRule(this, parsed);
        },
      });
    }
  }
}

export class CSSKeyframeRule extends CSSRule {
  #style: CSSStyleDeclaration | undefined;

  get keyText(): string { return this.cssText.slice(0, blockStart(this.cssText)).trim(); }
  set keyText(value: string) {
    if (!this.#replace(`${String(value)} ${this.cssText.slice(blockStart(this.cssText))}`)) {
      throw new DOMException("The key is invalid", "SyntaxError");
    }
  }
  get style(): CSSStyleDeclaration {
    return this.#style ??= new CSSStyleDeclaration({
      read: () => blockText(this.cssText),
      commit: text => void this.#replace(`${this.keyText} { ${text} }`),
    });
  }
  set style(value: string) { this.style.cssText = String(value); }

  #replace(text: string): boolean {
    const frame = parsedKeyframe(this, text);
    if (frame === null) return false;
    setText(this, frame);
    if (this.parentRule !== null) rebuildBlock(this.parentRule);
    return true;
  }
}

/** One keyframe as the engine serializes it, or null if the text is not one. */
function parsedKeyframe(rule: CSSRule, text: string): string | null {
  const parsed = editableSource(rule).parse(`@keyframes a { ${text} }`);
  const frames = parsed === null ? [] : blockItems(blockText(parsed));
  return frames.length === 1 ? frames[0].text : null;
}

/** A keyframe selector in the form that the engine writes it. */
function keyText(text: string): string {
  return text.split(",").map(key => key.trim().toLowerCase().replace(/^from$/, "0%").replace(/^to$/, "100%")).join(", ");
}

export class CSSKeyframesRule extends CSSRule {
  readonly [index: number]: CSSKeyframeRule;

  get name(): string { return unescaped(prelude(this)); }
  set name(value: string) {
    const name = String(value);
    // A name that is a keyword can only be a string.
    const written = /^(?:none|initial|inherit|unset|revert|revert-layer|default|)$/i.test(name) ? `"${name}"` : escapeIdentifier(name);
    replaceRule(this, `${/^@[\w-]+/.exec(this.cssText)![0]} ${written} ${this.cssText.slice(blockStart(this.cssText))}`);
  }
  get cssRules(): CSSRuleList { return block(this).list; }
  get length(): number { return block(this).rules.length; }

  appendRule(rule: string): void {
    if (arguments.length === 0) throw new TypeError("appendRule requires a rule");
    const frame = parsedKeyframe(this, String(rule));
    if (frame === null) return;
    block(this).rules.push(new CSSKeyframeRule(internal, this, frame));
    rebuildBlock(this);
  }

  deleteRule(select: string): void {
    if (arguments.length === 0) throw new TypeError("deleteRule requires a selector");
    const rule = this.findRule(select);
    if (rule === null) return;
    editableSource(this);
    const { rules } = block(this);
    rules.splice(rules.indexOf(rule), 1);
    ruleParents.set(rule, null);
    rebuildBlock(this);
  }

  findRule(select: string): CSSKeyframeRule | null {
    if (arguments.length === 0) throw new TypeError("findRule requires a selector");
    const key = keyText(String(select));
    // The last of several that say the same applies.
    return (block(this).rules as CSSKeyframeRule[]).findLast(rule => rule.keyText === key) ?? null;
  }

  static {
    // The keyframes by index, which an object of its own class cannot look up.
    Object.setPrototypeOf(this.prototype, new Proxy(Object.create(CSSRule.prototype), {
      get(target, key, receiver) {
        const index = typeof key === "string" && /^\d+$/.test(key) ? Number(key) : -1;
        return index < 0 ? Reflect.get(target, key, receiver) : block(receiver as CSSKeyframesRule).rules[index];
      },
    }));
  }
}

type Import = { href: string; layer: string | null; supports: string | null; media: string };

function parsedImport(rule: CSSRule): Import {
  const [, url, after] = /^@import url\(("(?:\\[^]|[^"\\])*")\)\s*([^]*?);?\s*$/.exec(rule.cssText)!;
  let rest = after, layer: string | null = null, supports: string | null = null;
  const named = /^layer(?=\(|\s|$)/.exec(rest);
  if (named !== null) {
    rest = rest.slice(5);
    [layer, rest] = parenthesized(rest) ?? ["", rest.trim()];
  }
  if (rest.startsWith("supports(")) [supports, rest] = parenthesized(rest.slice(8))!;
  return { href: unescaped(url), layer, supports, media: rest };
}

export class CSSImportRule extends CSSRule {
  #media: MediaList | undefined;
  #sheet: CSSStyleSheet | undefined;

  get href(): string { return parsedImport(this).href; }
  get layerName(): string | null { return parsedImport(this).layer; }
  get supportsText(): string | null { return parsedImport(this).supports; }
  get media(): MediaList {
    return this.#media ??= new MediaList(internal, {
      read: () => parsedImport(this).media,
      write: text => replaceRule(this, `${this.cssText.slice(0, this.cssText.length - 1 - parsedImport(this).media.length)} ${text};`),
      rule: this,
    });
  }
  set media(value: string) { this.media.mediaText = String(value); }

  /** The imported sheet, or null while there is none. Its rules cannot be edited. */
  get styleSheet(): CSSStyleSheet | null {
    if (this.#sheet !== undefined) return this.#sheet;
    const parent = this.parentStyleSheet;
    const source = parent === null ? null : sheets.get(parent)!.source;
    const base = source?.base?.();
    if (parent === null || base === undefined) return null;
    const { URL } = globalThis as unknown as { URL: new (url: string, base: string) => { href: string } };
    let href: string;
    try { href = new URL(this.href, base).href; } catch { return null; }
    // A sheet that imports one around it does not load it again.
    for (let sheet: CSSStyleSheet | null = parent; sheet !== null; sheet = sheet.parentStyleSheet) {
      if (sheets.get(sheet)!.source?.base?.() === href) return null;
    }
    const rules = source!.imported!(href);
    const locked = () => { throw new DOMException("The rules of an imported stylesheet cannot be changed", "NotAllowedError"); };
    const imported = new CSSStyleSheet(internal as unknown as SheetInit, {
      owner: null, href, disabled: false, importer: this,
      source: { read: () => rules ?? [], parse: locked, insert: locked, remove: locked, base: () => href, imported: source!.imported },
    });
    // One that did not load is empty, and can still load.
    if (rules !== null) this.#sheet = imported;
    return imported;
  }
}

/** The queries in a media query list that the engine serialized. */
function mediaQueries(text: string): string[] {
  return text === "" ? [] : text.split(/,(?![^(]*\))/).map(query => query.trim());
}

/** The one media query in a text, as the engine serializes it. */
function mediaQuery(rule: CSSRule, medium: string): string | null {
  const text = editableSource(rule).parse(`@media ${String(medium)} {}`);
  const queries = text === null ? [] : mediaQueries(text.slice(0, blockStart(text)).replace(/^@media/, "").trim());
  return queries.length === 1 ? queries[0] : null;
}

/** The rule that a list of media queries is part of. */
type MediaHost = { read(): string; write(text: string): void; rule: CSSRule };
const mediaHosts = new WeakMap<MediaList, MediaHost>();

export class MediaList implements Iterable<string> {
  readonly [index: number]: string;
  constructor(token?: symbol, host?: MediaHost) {
    if (token !== internal || host === undefined) throw new TypeError("Illegal MediaList constructor");
    const list = indexed(this, () => mediaQueries(host.read()));
    mediaHosts.set(list, host);
    return list;
  }
  get mediaText(): string { return mediaHosts.get(this)!.read(); }
  set mediaText(value: string) { mediaHosts.get(this)!.write(value === null ? "" : String(value)); }
  get length(): number { return mediaQueries(this.mediaText).length; }
  item(index: number): string | null { return this[index >>> 0] ?? null; }
  appendMedium(medium: string): void {
    const query = mediaQuery(mediaHosts.get(this)!.rule, medium);
    const queries = mediaQueries(this.mediaText);
    if (query !== null && !queries.includes(query)) this.mediaText = [...queries, query].join(", ");
  }
  deleteMedium(medium: string): void {
    const query = mediaQuery(mediaHosts.get(this)!.rule, medium);
    const queries = mediaQueries(this.mediaText);
    if (query === null || !queries.includes(query)) throw new DOMException("There is no such media query", "NotFoundError");
    this.mediaText = queries.filter(other => other !== query).join(", ");
  }
  toString(): string { return this.mediaText; }
  *[Symbol.iterator](): IterableIterator<string> { for (let index = 0; index < this.length; index++) yield this[index]; }
}

export class CSSMediaRule extends CSSConditionRule {
  #media: MediaList | undefined;
  get media(): MediaList {
    return this.#media ??= new MediaList(internal, {
      read: () => prelude(this),
      write: text => replaceRule(this, `@media ${text} ${this.cssText.slice(blockStart(this.cssText))}`),
      rule: this,
    });
  }
  set media(value: string) { this.media.mediaText = String(value); }
}

function createRule(owner: CSSStyleSheet | CSSRule, text: string): CSSRule {
  const name = /^@([\w-]+)/.exec(text)?.[1];
  const Rule = name === undefined ? CSSStyleRule : name === "layer" && isLayerStatement(text) ? CSSLayerStatementRule :
    atRules.get(name) ?? CSSRule;
  return new Rule(internal, owner, text);
}

const atRules = new Map<string, typeof CSSRule>([
  ["font-face", CSSFontFaceRule], ["layer", CSSLayerBlockRule], ["media", CSSMediaRule], ["supports", CSSSupportsRule],
  ["container", CSSContainerRule],
  ["import", CSSImportRule], ["keyframes", CSSKeyframesRule], ["-webkit-keyframes", CSSKeyframesRule],
  ["namespace", CSSNamespaceRule], ["property", CSSPropertyRule], ["scope", CSSScopeRule],
  ["starting-style", CSSStartingStyleRule], ["counter-style", CSSCounterStyleRule],
]);

/** The source of the stylesheet that a rule is in. */
function editableSource(rule: CSSRule): SheetSource {
  const state = rule.parentStyleSheet === null ? undefined : sheets.get(rule.parentStyleSheet)!;
  if (!state?.source) throw new DOMException("The rule has no stylesheet", "NotAllowedError");
  if (state.constructed?.replacing) throw new DOMException("The stylesheet is being replaced", "NotAllowedError");
  return state.source;
}

/** Writes a rule again from the rules in its block. */
function rebuildBlock(rule: CSSRule): void {
  const own = rule instanceof CSSStyleRule ? ownDeclarations(rule) : "";
  replaceRule(rule, `${rule.cssText.slice(0, blockStart(rule.cssText))}{ ${withChildren(rule, own)} }`);
}

/** Gives a rule new text in its place, unless the text is not one valid rule of its kind. */
function replaceRule(rule: CSSRule, text: string): void {
  const sheet = rule.parentStyleSheet;
  const source = sheet === null ? null : sheets.get(sheet)!.source;
  const serialized = source?.parse(text) ?? null;
  if (sheet === null || source === null || serialized === null ||
      serialized.startsWith("@") !== rule.cssText.startsWith("@")) return;
  const group = ruleParents.get(rule);
  if (group) {
    setText(rule, serialized);
    rebuildBlock(group);
    return;
  }
  const index = rules(sheet).indexOf(rule);
  if (index === -1) return;
  source.remove(index);
  source.insert(index, serialized);
  setText(rule, serialized);
}

const legacyRuleTypes = new Map([
  ["import", CSSRule.IMPORT_RULE], ["media", CSSRule.MEDIA_RULE], ["font-face", CSSRule.FONT_FACE_RULE],
  ["page", CSSRule.PAGE_RULE], ["keyframes", CSSRule.KEYFRAMES_RULE], ["-webkit-keyframes", CSSRule.KEYFRAMES_RULE],
  ["namespace", CSSRule.NAMESPACE_RULE], ["counter-style", CSSRule.COUNTER_STYLE_RULE],
  ["supports", CSSRule.SUPPORTS_RULE], ["font-feature-values", CSSRule.FONT_FEATURE_VALUES_RULE],
]);

const lists = new WeakMap<CSSRuleList | StyleSheetList, () => readonly (CSSRule | CSSStyleSheet)[]>();

export class CSSRuleList implements Iterable<CSSRule> {
  readonly [index: number]: CSSRule;
  constructor(token?: symbol, read?: () => readonly CSSRule[]) {
    if (token !== internal || read === undefined) throw new TypeError("Illegal CSSRuleList constructor");
    const list = indexed(this, read);
    lists.set(list, read);
    return list;
  }
  get length(): number { return lists.get(this)!().length; }
  item(index: number): CSSRule | null { return this[index >>> 0] ?? null; }
  *[Symbol.iterator](): IterableIterator<CSSRule> { for (let index = 0; index < this.length; index++) yield this[index]; }
}

export class StyleSheetList implements Iterable<CSSStyleSheet> {
  readonly [index: number]: CSSStyleSheet;
  constructor(token?: symbol, read?: () => readonly CSSStyleSheet[]) {
    if (token !== internal || read === undefined) throw new TypeError("Illegal StyleSheetList constructor");
    const list = indexed(this, read);
    lists.set(list, read);
    return list;
  }
  get length(): number { return lists.get(this)!().length; }
  item(index: number): CSSStyleSheet | null { return this[index >>> 0] ?? null; }
  *[Symbol.iterator](): IterableIterator<CSSStyleSheet> { for (let index = 0; index < this.length; index++) yield this[index]; }
}

function rules(sheet: CSSStyleSheet): CSSRule[] {
  const state = sheets.get(sheet)!;
  return state.rules ??= (state.source?.read() ?? []).map(text => createRule(sheet, text));
}

/** Whether an @layer rule only names layers. */
function isLayerStatement(text: string): boolean {
  return /^@layer\b[^{}]*;\s*$/.test(text);
}

function ruleOrder(rule: CSSRule): number {
  if (rule.type === CSSRule.IMPORT_RULE) return 1;
  if (rule.type === CSSRule.NAMESPACE_RULE) return 2;
  return isLayerStatement(rule.cssText) ? 0 : 3;
}

/** What a sheet of any language has. */
export class StyleSheet {
  constructor(token: symbol) { if (token !== internal) throw new TypeError("Failed to construct 'StyleSheet': Illegal constructor"); }

  get type(): string { return "text/css"; }
  get href(): string | null { return sheetState(this).href; }
  get ownerNode(): Element | null { return sheetState(this).owner; }
  get parentStyleSheet(): CSSStyleSheet | null { return sheetState(this).importer?.parentStyleSheet ?? null; }
  get title(): string | null { return this.ownerNode?.getAttribute("title") ?? null; }
  get disabled(): boolean { return sheetState(this).disabled; }
  set disabled(value: boolean) {
    const state = sheetState(this);
    const disabled = Boolean(value);
    const changed = disabled !== state.disabled;
    state.disabled = disabled;
    state.owner?.toggleAttribute("disabled", state.disabled);
    if (changed) state.constructed?.disabledChanged();
  }
}
const sheetState = (sheet: StyleSheet): SheetState => sheets.get(sheet as CSSStyleSheet)!;

export class CSSStyleSheet extends StyleSheet {
  constructor(options?: SheetInit | null, state?: SheetState) {
    super(internal);
    if (options === internal as unknown && state !== undefined) {
      sheets.set(this, state);
      return;
    }
    if (options !== undefined && options !== null && typeof options !== "object") {
      throw new TypeError("CSSStyleSheetInit must be an object");
    }
    if (constructSheet === undefined) throw new TypeError("Illegal constructor");
    const init = options ?? {};
    const media = init.media === undefined ? "" : String(init.media);
    if (init.baseURL !== undefined) {
      const URL = (globalThis as { URL?: new (url: string) => unknown }).URL;
      try { if (URL !== undefined) new URL(String(init.baseURL)); }
      catch { throw new DOMException("The base URL is invalid", "NotAllowedError"); }
    }
    const { source, constructed } = constructSheet(this, media);
    sheets.set(this, { owner: null, href: null, source, disabled: Boolean(init.disabled), constructed });
  }

  get ownerRule(): CSSImportRule | null { return sheets.get(this)!.importer ?? null; }

  replace(text: string): Promise<CSSStyleSheet> {
    const constructed = sheets.get(this)!.constructed;
    if (constructed === undefined) {
      return Promise.reject(new DOMException("Only constructed stylesheets can be replaced", "NotAllowedError"));
    }
    if (constructed.replacing) {
      return Promise.reject(new DOMException("The stylesheet is already being replaced", "NotAllowedError"));
    }
    const value = String(text);
    constructed.replacing = true;
    return new Promise(resolve => constructed.queue(() => {
      this.#replace(value);
      constructed.replacing = false;
      resolve(this);
    }));
  }

  replaceSync(text: string): void {
    if (arguments.length === 0) throw new TypeError("replaceSync requires text");
    const constructed = sheets.get(this)!.constructed;
    if (constructed === undefined) throw new DOMException("Only constructed stylesheets can be replaced", "NotAllowedError");
    if (constructed.replacing) throw new DOMException("The stylesheet is being replaced", "NotAllowedError");
    this.#replace(String(text));
  }

  // The engine parses the text and drops @import rules, as constructed sheets do.
  #replace(text: string): void {
    const state = sheets.get(this)!;
    for (const rule of state.rules ?? []) ruleOwners.set(rule, null);
    state.rules = undefined;
    state.constructed!.replace(text);
  }

  get cssRules(): CSSRuleList {
    rules(this);
    const state = sheets.get(this)!;
    return state.list ??= new CSSRuleList(internal, () => rules(this));
  }

  /** The legacy name of cssRules. */
  get rules(): CSSRuleList { return this.cssRules; }

  insertRule(rule: string, index = 0): number {
    if (arguments.length === 0) throw new TypeError("insertRule requires a rule");
    const text = String(rule);
    const offset = index >>> 0;
    const current = rules(this);
    if (offset > current.length) throw new DOMException("Rule index is out of bounds", "IndexSizeError");
    const { source, constructed } = sheets.get(this)!;
    if (source === null) throw new DOMException("The stylesheet has been detached", "NotAllowedError");
    if (constructed?.replacing) throw new DOMException("The stylesheet is being replaced", "NotAllowedError");
    const serialized = source.parse(text);
    if (serialized === null) throw new DOMException("Expected one CSS rule", "SyntaxError");
    const entry = createRule(this, serialized);
    if (entry.type === CSSRule.NAMESPACE_RULE && current.some(rule => ruleOrder(rule) === 3)) {
      throw new DOMException("A namespace rule has to come before other rules", "InvalidStateError");
    }
    // The rules are in order, so the next ones on both sides that have a place in it decide.
    const order = ruleOrder(entry);
    let before = offset - 1, after = offset;
    while (before >= 0 && ruleOrder(current[before]) === 0) before--;
    while (after < current.length && ruleOrder(current[after]) === 0) after++;
    if (order !== 0 && (before >= 0 && ruleOrder(current[before]) > order ||
      after < current.length && ruleOrder(current[after]) < order)) {
      throw new DOMException("Rule cannot be inserted at this position", "HierarchyRequestError");
    }
    source.insert(offset, serialized);
    current.splice(offset, 0, entry);
    if (entry instanceof CSSImportRule) source.load?.();
    return offset;
  }

  deleteRule(index: number): void {
    if (arguments.length === 0) throw new TypeError("deleteRule requires an index");
    const offset = index >>> 0;
    const current = rules(this);
    if (offset >= current.length) throw new DOMException("Rule index is out of bounds", "IndexSizeError");
    const state = sheets.get(this)!;
    if (state.constructed?.replacing) throw new DOMException("The stylesheet is being replaced", "NotAllowedError");
    state.source?.remove(offset);
    ruleOwners.set(current[offset], null);
    current.splice(offset, 1);
  }
}

export function createSheet(owner: Element, href: string | null, source: SheetSource): CSSStyleSheet {
  return new CSSStyleSheet(internal as unknown as SheetInit, { owner, href, source, disabled: owner.hasAttribute("disabled") });
}

export function detachSheet(sheet: CSSStyleSheet): void {
  const state = sheets.get(sheet)!;
  state.owner = null;
  // A held sheet can still be edited after disassociation from its owner.
  const parse = state.source?.parse;
  state.source = parse === undefined ? null : { parse, read: () => [], insert() {}, remove() {} };
}

export function styleSheetList(read: () => readonly CSSStyleSheet[]): StyleSheetList {
  return new StyleSheetList(internal, read);
}
