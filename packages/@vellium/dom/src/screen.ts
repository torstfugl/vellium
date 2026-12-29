// SPDX-License-Identifier: MIT
// `screen`, `visualViewport` and the window's outer size and place.

import { nativeRead } from "./document.js";
import type { Document } from "./document.js";
import { dispatchTrustedEvent, DOMException, Event, EventTarget } from "./events.js";
import { reflectedEvent } from "./handlers.js";
import { webInterfaces } from "./interfaces.js";

type Sides = readonly [left: number, top: number, width: number, height: number];
type Host = { windowPlacement?(): number[] | undefined };
type View = { innerWidth: number; innerHeight: number; pageXOffset: number; pageYOffset: number; top?: View };

const token = Symbol("screen constructor");
const changes = new WeakMap<Document, () => void>();
const resizes = new WeakMap<object, () => void>();

/** The window is on another screen, or its screen changed. */
export function dispatchScreenChange(document: Document): void { changes.get(document)?.(); }
export function notifyWindowResize(global: EventTarget): void {
  dispatchTrustedEvent(global, new Event("resize"));
  resizes.get(global)?.();
}

export function installScreen(global: Record<PropertyKey, unknown>, document: Document, host: Host): void {
  const view = global as unknown as View;
  /** The window's sides, or its screen's. A page without a window has a screen of its own size, as in headless Chromium. */
  const sides = (screen: boolean): Sides => {
    const placement = host.windowPlacement?.();
    if (placement !== undefined) return placement.slice(screen ? 4 : 0, screen ? 8 : 4) as unknown as Sides;
    const { innerWidth, innerHeight } = view.top ?? view;
    return [0, 0, innerWidth, innerHeight];
  };
  const side = (name: number, screen = true) => sides(screen)[name];

  class ScreenOrientation extends EventTarget {
    constructor(check: symbol) {
      if (check !== token) throw new TypeError("Illegal constructor");
      super();
    }
    get angle(): number { return 0; }
    get type(): string {
      const [, , width, height] = sides(true);
      return width >= height ? "landscape-primary" : "portrait-primary";
    }
    lock(orientation: string): Promise<void> {
      if (arguments.length === 0) return Promise.reject(new TypeError("lock requires an orientation"));
      void orientation;
      return Promise.reject(new DOMException("screen.orientation.lock() is not available on this device.", "NotSupportedError"));
    }
    unlock(): void {}
  }
  reflectedEvent(ScreenOrientation.prototype, "change");

  class Screen extends EventTarget {
    readonly #orientation = new ScreenOrientation(token);
    constructor(check: symbol) {
      if (check !== token) throw new TypeError("Illegal constructor");
      super();
    }
    // The window system's bars are not known, so the whole screen counts as available.
    get availLeft(): number { return side(0); }
    get availTop(): number { return side(1); }
    get availWidth(): number { return side(2); }
    get availHeight(): number { return side(3); }
    get width(): number { return side(2); }
    get height(): number { return side(3); }
    get colorDepth(): number { return 24; }
    get pixelDepth(): number { return 24; }
    get orientation(): ScreenOrientation { return this.#orientation; }
  }

  reflectedEvent(Screen.prototype, "change");

  const port = () => (nativeRead(document, 16) as { width: number; height: number } | undefined) ??
    { width: view.innerWidth, height: view.innerHeight };
  // Pinch zoom does not exist here, so this is always the layout viewport.
  class VisualViewport extends EventTarget {
    constructor(check: symbol) {
      if (check !== token) throw new TypeError("Illegal constructor");
      super();
    }
    get offsetLeft(): number { return 0; }
    get offsetTop(): number { return 0; }
    get pageLeft(): number { return view.pageXOffset; }
    get pageTop(): number { return view.pageYOffset; }
    get width(): number { return port().width; }
    get height(): number { return port().height; }
    get scale(): number { return 1; }
  }
  for (const type of ["resize", "scroll", "scrollend"]) reflectedEvent(VisualViewport.prototype, type);

  webInterfaces(Screen, ScreenOrientation, VisualViewport);
  const screen = new Screen(token), viewport = new VisualViewport(token);
  let orientation = screen.orientation.type;
  changes.set(document, () => {
    dispatchTrustedEvent(screen, new Event("change"));
    if (orientation === screen.orientation.type) return;
    orientation = screen.orientation.type;
    dispatchTrustedEvent(screen.orientation, new Event("change"));
  });
  resizes.set(global, () => { dispatchTrustedEvent(viewport, new Event("resize")); });

  Object.assign(global, { Screen, ScreenOrientation, VisualViewport });
  const values = {
    screen: () => screen, visualViewport: () => viewport,
    outerWidth: () => side(2, false), outerHeight: () => side(3, false),
    screenX: () => side(0, false), screenY: () => side(1, false),
    screenLeft: () => side(0, false), screenTop: () => side(1, false),
  };
  for (const [name, get] of Object.entries(values)) {
    Object.defineProperty(global, name, {
      configurable: true, enumerable: true, get,
      // As [Replaceable] does.
      set(value: unknown) { Object.defineProperty(global, name, { value, writable: true, configurable: true, enumerable: true }); },
    });
  }
}
