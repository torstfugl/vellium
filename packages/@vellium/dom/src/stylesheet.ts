// SPDX-License-Identifier: MIT

import { indexed } from "./collections.js";
import type { Element } from "./document.js";
import { DOMException } from "./events.js";
import { CSSStyleDeclaration } from "./style.js";

const internal = Symbol("CSSOM constructor");
const sheets = new WeakMap<CSSStyleSheet, SheetState>();
const ruleOwners = new WeakMap<CSSRule, CSSStyleSheet | null>();
/** The rule around a rule, and null once it was taken out of it. */
const ruleParents = new WeakMap<CSSRule, CSSGroupingRule | null>();

export type SheetSource = {
  read(): readonly string[];
  parse(rule: string): string | null;
  insert(index: number, rule: string): void;
  remove(index: number): void;
};

type SheetState = {
  owner: Element | null;
  href: string | null;
  source: SheetSource | null;
  rules?: CSSRule[];
  list?: CSSRuleList;
  disabled: boolean;
  constructed?: Constructed;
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

  constructor(token?: symbol, owner?: CSSStyleSheet | CSSGroupingRule, text = "") {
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

export class CSSStyleRule extends CSSRule {
  #style: CSSStyleDeclaration | undefined;

  get selectorText(): string { return this.cssText.slice(0, blockStart(this.cssText)).trim(); }
  set selectorText(value: string) { replaceRule(this, `${String(value)} ${this.cssText.slice(blockStart(this.cssText))}`); }
  get style(): CSSStyleDeclaration {
    return this.#style ??= new CSSStyleDeclaration({
      read: () => this.cssText.slice(blockStart(this.cssText) + 1, this.cssText.lastIndexOf("}")),
      commit: text => replaceRule(this, `${this.selectorText} { ${text} }`),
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

/** The rules in the block of a rule that the engine serialized. */
function nestedRules(text: string): string[] {
  const body = text.slice(blockStart(text) + 1, text.lastIndexOf("}"));
  const found: string[] = [];
  let depth = 0, start = 0;
  for (const { 0: token, index } of body.matchAll(/\\[^]|"(?:\\[^]|[^"\\])*"|'(?:\\[^]|[^'\\])*'|[{}()[\];]/g)) {
    if (token === "{" || token === "(" || token === "[") depth++;
    else if (token === "}" || token === ")" || token === "]") depth--;
    if (depth !== 0 || token !== "}" && token !== ";") continue;
    found.push(body.slice(start, index + 1).trim());
    start = index + 1;
  }
  return found;
}

/** A rule with other rules in its block. An edit gives the rules around it new text as well. */
export class CSSGroupingRule extends CSSRule {
  #rules: CSSRule[] | undefined;
  #list: CSSRuleList | undefined;

  #children(): CSSRule[] { return this.#rules ??= nestedRules(this.cssText).map(text => createRule(this, text)); }

  get cssRules(): CSSRuleList { return this.#list ??= new CSSRuleList(internal, () => this.#children()); }

  insertRule(rule: string, index = 0): number {
    if (arguments.length === 0) throw new TypeError("insertRule requires a rule");
    const text = String(rule);
    const offset = index >>> 0;
    const children = this.#children();
    if (offset > children.length) throw new DOMException("Rule index is out of bounds", "IndexSizeError");
    if (/^\s*@(import|namespace)\b/i.test(text)) {
      throw new DOMException("This rule cannot be in another", "HierarchyRequestError");
    }
    const serialized = editableSource(this).parse(text);
    if (serialized === null) throw new DOMException("Expected one CSS rule", "SyntaxError");
    children.splice(offset, 0, createRule(this, serialized));
    rebuildGroup(this);
    return offset;
  }

  deleteRule(index: number): void {
    if (arguments.length === 0) throw new TypeError("deleteRule requires an index");
    const offset = index >>> 0;
    const children = this.#children();
    if (offset >= children.length) throw new DOMException("Rule index is out of bounds", "IndexSizeError");
    editableSource(this);
    const [removed] = children.splice(offset, 1);
    ruleParents.set(removed, null);
    rebuildGroup(this);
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

/** The queries in a media query list that the engine serialized. */
function mediaQueries(text: string): string[] {
  return text === "" ? [] : text.split(/,(?![^(]*\))/).map(query => query.trim());
}

/** The one media query in a text, as the engine serializes it. */
function mediaQuery(rule: CSSMediaRule, medium: string): string | null {
  const text = editableSource(rule).parse(`@media ${String(medium)} {}`);
  const queries = text === null ? [] : mediaQueries(text.slice(0, blockStart(text)).replace(/^@media/, "").trim());
  return queries.length === 1 ? queries[0] : null;
}

const mediaRules = new WeakMap<MediaList, CSSMediaRule>();

export class MediaList implements Iterable<string> {
  readonly [index: number]: string;
  constructor(token?: symbol, rule?: CSSMediaRule) {
    if (token !== internal || rule === undefined) throw new TypeError("Illegal MediaList constructor");
    const list = indexed(this, () => mediaQueries(prelude(rule)));
    mediaRules.set(list, rule);
    return list;
  }
  get mediaText(): string { return prelude(mediaRules.get(this)!); }
  set mediaText(value: string) {
    const rule = mediaRules.get(this)!;
    replaceRule(rule, `@media ${value === null ? "" : String(value)} ${rule.cssText.slice(blockStart(rule.cssText))}`);
  }
  get length(): number { return mediaQueries(this.mediaText).length; }
  item(index: number): string | null { return this[index >>> 0] ?? null; }
  appendMedium(medium: string): void {
    const query = mediaQuery(mediaRules.get(this)!, medium);
    const queries = mediaQueries(this.mediaText);
    if (query !== null && !queries.includes(query)) this.mediaText = [...queries, query].join(", ");
  }
  deleteMedium(medium: string): void {
    const query = mediaQuery(mediaRules.get(this)!, medium);
    const queries = mediaQueries(this.mediaText);
    if (query === null || !queries.includes(query)) throw new DOMException("There is no such media query", "NotFoundError");
    this.mediaText = queries.filter(other => other !== query).join(", ");
  }
  toString(): string { return this.mediaText; }
  *[Symbol.iterator](): IterableIterator<string> { for (let index = 0; index < this.length; index++) yield this[index]; }
}

export class CSSMediaRule extends CSSConditionRule {
  #media: MediaList | undefined;
  get media(): MediaList { return this.#media ??= new MediaList(internal, this); }
  set media(value: string) { this.media.mediaText = String(value); }
}

function createRule(owner: CSSStyleSheet | CSSGroupingRule, text: string): CSSRule {
  const name = /^@([\w-]+)/.exec(text)?.[1];
  const Rule = name === undefined ? CSSStyleRule : name === "layer" && isLayerStatement(text) ? CSSLayerStatementRule :
    atRules.get(name) ?? CSSRule;
  return new Rule(internal, owner, text);
}

const atRules = new Map<string, typeof CSSRule>([
  ["font-face", CSSFontFaceRule], ["layer", CSSLayerBlockRule], ["media", CSSMediaRule], ["supports", CSSSupportsRule],
  ["container", CSSContainerRule],
]);

/** The source of the stylesheet that a rule is in. */
function editableSource(rule: CSSRule): SheetSource {
  const state = rule.parentStyleSheet === null ? undefined : sheets.get(rule.parentStyleSheet)!;
  if (!state?.source) throw new DOMException("The rule has no stylesheet", "NotAllowedError");
  if (state.constructed?.replacing) throw new DOMException("The stylesheet is being replaced", "NotAllowedError");
  return state.source;
}

/** Writes a group again from the rules in it. */
function rebuildGroup(group: CSSGroupingRule): void {
  const children = Array.from(group.cssRules, rule => rule.cssText);
  replaceRule(group, `${group.cssText.slice(0, blockStart(group.cssText))}{ ${children.join(" ")} }`);
}

/** Gives a rule new text in its place, unless the text is not one valid rule of its kind. */
function replaceRule(rule: CSSStyleRule | CSSFontFaceRule | CSSGroupingRule, text: string): void {
  const sheet = rule.parentStyleSheet;
  const source = sheet === null ? null : sheets.get(sheet)!.source;
  const serialized = source?.parse(text) ?? null;
  if (sheet === null || source === null || serialized === null ||
      serialized.startsWith("@") !== rule.cssText.startsWith("@")) return;
  const group = ruleParents.get(rule);
  if (group) {
    setText(rule, serialized);
    rebuildGroup(group);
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

export class CSSStyleSheet {
  constructor(options?: SheetInit | null, state?: SheetState) {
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

  get type(): string { return "text/css"; }
  get href(): string | null { return sheets.get(this)!.href; }
  get ownerNode(): Element | null { return sheets.get(this)!.owner; }
  get parentStyleSheet(): null { return null; }
  get ownerRule(): null { return null; }
  get title(): string | null { return this.ownerNode?.getAttribute("title") ?? null; }
  get disabled(): boolean { return sheets.get(this)!.disabled; }
  set disabled(value: boolean) {
    const state = sheets.get(this)!;
    const disabled = Boolean(value);
    const changed = disabled !== state.disabled;
    state.disabled = disabled;
    state.owner?.toggleAttribute("disabled", state.disabled);
    if (changed) state.constructed?.disabledChanged();
  }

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
