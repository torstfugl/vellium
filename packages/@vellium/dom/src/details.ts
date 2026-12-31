// SPDX-License-Identifier: MIT
// <details>: what it shows, its groups and its toggle events.

import {
  assignSlots, attributeChanged, buildParts, controlShadow, defineElementInterface, knownDescendants, HTMLElement, HTMLSlotElement, implementsNode, Node,
  queueDocumentTask, reflect,
} from "./document.js";
import { dispatchTrustedEvent, ToggleEvent } from "./events.js";

type Parts = { content: HTMLElement; fallback: HTMLElement };
const parts = new WeakMap<HTMLElement, Parts>();
/** The event that is to come, with the state before the changes that it tells of. */
const toggles = new WeakMap<HTMLElement, { oldState: "open" | "closed" }>();

const isSummary = (node: Node) => implementsNode(node, HTMLElement) && node.localName === "summary";

/** Which slot a child goes to. Only the first summary is one. */
function slotNameOf(child: Node): string {
  return isSummary(child) && [...child.parentElement!.children].find(isSummary) === child ? "summary" : "";
}

function show(details: HTMLElement): void {
  const { content, fallback } = parts.get(details)!;
  const open = details.hasAttribute("open");
  content.hidden = !open;
  fallback.toggleAttribute("open", open);
}

function build(details: HTMLElement): void {
  if (parts.has(details)) return;
  const { ownerDocument } = details;
  const root = controlShadow(details, slotNameOf);
  const slot = (name: string) => {
    const element = ownerDocument.createElement("slot") as HTMLSlotElement;
    if (name !== "") element.setAttribute("name", name);
    root.appendChild(element);
    return element;
  };
  const fallback = ownerDocument.createElement("summary") as HTMLElement;
  fallback.setAttribute("part", "-vellium-details-summary");
  fallback.textContent = "Details";
  slot("summary").appendChild(fallback);
  const content = slot("");
  content.setAttribute("part", "-vellium-details-content");
  parts.set(details, { content, fallback });
  show(details);
  assignSlots(root);
}

/** The others of its group that are open. A group is what has one name in one tree. */
function* openRivals(details: HTMLDetailsElement): Iterable<HTMLDetailsElement> {
  const { name } = details;
  if (name === "") return;
  for (const node of knownDescendants(details.getRootNode())) {
    if (node !== details && implementsNode(node, HTMLDetailsElement) && node.open && node.name === name) yield node;
  }
}

export class HTMLDetailsElement extends HTMLElement {
  declare open: boolean;
  declare name: string;

  override [attributeChanged](name: string, oldValue: string | null = null): void {
    super[attributeChanged](name, oldValue);
    if (name === "name" && this.open) this.#yield();
    if (name !== "open" || (oldValue !== null) === this.open) return;
    const { open } = this;
    if (parts.has(this)) show(this);
    // Another change before the event takes its place and its turn.
    const toggle = { oldState: toggles.get(this)?.oldState ?? (open ? "closed" : "open") } as const;
    toggles.set(this, toggle);
    queueDocumentTask(this.ownerDocument, () => {
      if (toggles.get(this) !== toggle) return;
      toggles.delete(this);
      dispatchTrustedEvent(this, new ToggleEvent("toggle", { oldState: toggle.oldState, newState: this.open ? "open" : "closed" }));
    });
    if (open) for (const rival of [...openRivals(this)]) rival.open = false;
  }

  /** Closes this one if another of its group is open. */
  #yield(): void { for (const _ of openRivals(this)) { this.open = false; return; } }

  static {
    buildParts("details", details => {
      build(details);
      if (implementsNode(details, HTMLDetailsElement) && details.open) details.#yield();
    });
  }
}
reflect(HTMLDetailsElement.prototype, { name: "name" });
reflect(HTMLDetailsElement.prototype, { open: "open" }, true);
defineElementInterface(HTMLDetailsElement, "details");
