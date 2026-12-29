// SPDX-License-Identifier: MIT
// The message that a browser shows at a control when it stops a form.

import { AbortController } from "./abort.js";
import { Document, hasLayout, HTMLElement, showOverlay } from "./document.js";

const LOOK = "margin: 0; box-sizing: border-box; width: max-content; max-width: min(320px, 100vw - 8px); padding: 8px 12px; border: 1px solid #0003; " +
  "border-radius: 8px; box-shadow: 0 2px 8px #0004; background: #fff; color: #1f1f1f; font: 13px/18px system-ui, sans-serif; " +
  "text-align: start; white-space: normal; overflow-wrap: anywhere; pointer-events: none; user-select: none; overflow: hidden";
/** The least room under a control that a message of two lines needs. */
const ROOM = 60;

let hide: (() => void) | undefined;
export function hideValidationBubble(): void { hide?.(); }

type View = { innerWidth: number; innerHeight: number; setTimeout(callback: () => void, ms: number): number; clearTimeout(id: number): void };

export function showValidationBubble(anchor: HTMLElement, message: string, title: string): void {
  hideValidationBubble();
  const document: Document = anchor.ownerDocument;
  const view = document.defaultView as unknown as View | null;
  if (view === null || !hasLayout(anchor)) return;
  const box = (anchor as HTMLElement & { getBoundingClientRect(): DOMRectLike }).getBoundingClientRect();
  const left = Math.max(4, Math.min(box.left, view.innerWidth - 328));
  const place = box.bottom + ROOM > view.innerHeight && box.top > ROOM ? `bottom: ${view.innerHeight - box.top + 6}px` : `top: ${box.bottom + 6}px`;
  const remove = showOverlay(document, {
    popover: "manual", role: "alert", style: `position: fixed; inset: auto; left: ${left}px; ${place}; ${LOOK}`,
  }, title === "" ? [message] : [message, title]);

  const over = new AbortController();
  const timer = view.setTimeout(() => hide?.(), Math.max(5000, (message.length + title.length) * 50));
  hide = () => {
    hide = undefined;
    over.abort();
    view.clearTimeout(timer);
    remove();
  };
  const options = { capture: true, signal: over.signal };
  for (const type of ["input", "blur", "keydown", "pointerdown", "scroll"]) document.addEventListener(type, () => hide?.(), options);
  (document.defaultView as unknown as Document).addEventListener("resize", () => hide?.(), options);
}

type DOMRectLike = { left: number; top: number; bottom: number };
