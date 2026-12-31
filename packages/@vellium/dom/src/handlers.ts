// SPDX-License-Identifier: MIT

// Event handler attributes (`onload`, `onmessage`, ...) for any EventTarget.
// It has no DOM dependency, so a worker realm can use it without a document.

import type { Event, EventTarget } from "./events.js";

type Handler = ((event: Event) => unknown) | null;
/** The handlers of one target, which mostly has one or none, in a list. */
type Installed = { type: string; callback: Exclude<Handler, null>; listener: (event: Event) => void; next: Installed | undefined };
const handlers = new WeakMap<EventTarget, Installed>();

function installed(target: EventTarget, type: string): Installed | undefined {
  let handler = handlers.get(target);
  while (handler !== undefined && handler.type !== type) handler = handler.next;
  return handler;
}

function uninstall(target: EventTarget, handler: Installed): void {
  const first = handlers.get(target)!;
  if (first !== handler) {
    let before = first;
    while (before.next !== handler) before = before.next!;
    before.next = handler.next;
  } else if (handler.next === undefined) handlers.delete(target);
  else handlers.set(target, handler.next);
}

export function reflectedEvent(prototype: object, type: string): void {
  Object.defineProperty(prototype, "on" + type, {
    configurable: true, enumerable: true,
    get(this: EventTarget): Handler { return installed(this, type)?.callback ?? null; },
    set(this: EventTarget, value: Handler) {
      const old = installed(this, type);
      if (typeof value !== "function") {
        if (old === undefined) return;
        this.removeEventListener(type, old.listener);
        uninstall(this, old);
      } else if (old !== undefined) {
        old.callback = value;
      } else {
        const handler: Installed = {
          type, callback: value, next: handlers.get(this),
          listener: (event: Event) => {
            if (handler.callback.call(this, event) === false) event.preventDefault();
          },
        };
        handlers.set(this, handler);
        this.addEventListener(type, handler.listener, { passive: false });
      }
    },
  });
}
