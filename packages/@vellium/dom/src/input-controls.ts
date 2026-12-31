// SPDX-License-Identifier: MIT
// Which inputs show parts in a shadow tree of their own. Each type's module says
// how it builds them and what the focus, keys and presses do there.

import { controlShadow } from "./document.js";
import type { Element, HTMLElement, HTMLInputElement, Node, ShadowRoot } from "./document.js";
import type { KeyboardEvent } from "./events.js";

/** Why parts are brought up to date: they are new, the value was set, or the name of an attribute that changed. */
export type Cause = "new" | "set" | string;
export type InputControl = {
  /** The attributes that the parts go by. */
  watches: ReadonlySet<string>;
  build(input: HTMLInputElement, part: PartMaker): HTMLElement;
  sync(input: HTMLInputElement, cause: Cause): void;
  /** The input has another type now, and its parts are gone. */
  dropped(input: HTMLInputElement): void;
  focused?(input: HTMLInputElement, backwards: boolean): void;
  /** The focus is about to go. */
  leaving?(input: HTMLInputElement, time: number | undefined): void;
  /** What a key does, or undefined if it is not for the control. */
  key?(input: HTMLInputElement, key: KeyboardEvent, time: number, text: string | null): boolean | undefined;
  /** The primary button went down on an element of `chain`, and the input has the focus. */
  pressed?(input: HTMLInputElement, chain: readonly Element[], time: number): void;
  /** What a click or `showPicker()` opens. */
  open?(input: HTMLInputElement, time?: number): void;
};
export type PartMaker = (name: string, parent: { appendChild(child: HTMLElement): unknown } | null, tag?: string) => HTMLElement;

const controls = new Map<string, InputControl>();
const shown = new WeakMap<HTMLInputElement, { control: InputControl; container: HTMLElement }>();
const roots = new WeakMap<HTMLInputElement, ShadowRoot>();
const owners = new WeakMap<Node, HTMLInputElement>();
/** The input that a node is a part of. */
export function inputAround(node: Node): HTMLInputElement | undefined { return owners.get(node.getRootNode()); }
/** The shadow tree of an input, which is made once and stays when its type changes. */
export function controlShadowOf(input: HTMLInputElement): ShadowRoot {
  let root = roots.get(input);
  if (root === undefined) {
    roots.set(input, root = controlShadow(input));
    owners.set(root, input);
  }
  return root;
}

export function inputControl(types: readonly string[], control: InputControl): void {
  for (const type of types) controls.set(type, control);
}
/** The control of an input whose parts are there. */
export function controlOf(input: HTMLInputElement): InputControl | undefined { return shown.get(input)?.control; }

/** Builds the parts of an input in the page, brings them up to date, or takes them away from another type. */
export function syncControl(input: HTMLInputElement, cause: Cause): void {
  let now = shown.get(input);
  // Most inputs have no parts, and only get them with their place in the page or another type.
  if (now === undefined && (cause !== "new" && cause !== "type" || !input.isConnected)) return;
  const control = controls.get(input.type);
  if (now !== undefined && now.control !== control) {
    shown.delete(input);
    now.container.remove();
    now.control.dropped(input);
    now = undefined;
  }
  if (control === undefined || now !== undefined && !(cause === "new" || cause === "set" || control.watches.has(cause))) return;
  if (now === undefined) {
    const container = control.build(input, (name, parent, tag = "div") => {
      const element = input.ownerDocument.createElement(tag) as HTMLElement;
      element.setAttribute("part", name);
      parent?.appendChild(element);
      return element;
    });
    shown.set(input, { control, container });
    controlShadowOf(input).appendChild(container);
    cause = "new";
  }
  control.sync(input, cause);
}
