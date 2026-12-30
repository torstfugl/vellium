// SPDX-License-Identifier: MIT

import { escapeIdentifier } from "./css-identifier.js";
import { Highlight, HighlightRegistry, highlights } from "./highlight.js";

/** Installs the CSS namespace and the Custom Highlight API behind `CSS.highlights`. */
export function installCSSNamespace(global: Record<PropertyKey, unknown>, host: { cssSupports(condition: string): boolean }): void {
  global.CSS = {
    escape: escapeIdentifier,
    supports(condition: string, value?: string): boolean {
      if (arguments.length === 0) throw new TypeError("CSS.supports requires a condition");
      return host.cssSupports(arguments.length === 1 ? String(condition) : `(${condition}: ${value})`);
    },
    highlights,
    [Symbol.toStringTag]: "CSS",
  };
  Object.assign(global, { Highlight, HighlightRegistry });
}
