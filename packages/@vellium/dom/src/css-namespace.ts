// SPDX-License-Identifier: MIT

import { escapeIdentifier } from "./css-identifier.js";
import { DOMException } from "./events.js";
import { Highlight, HighlightRegistry, highlights } from "./highlight.js";
import { CSSNumericValue, CSSStyleValue, CSSUnitValue, unitFactories } from "./typed-values.js";

type PropertyDefinition = { name: string; syntax?: string; inherits: boolean; initialValue?: string };
type Host = {
  cssSupports(condition: string): boolean;
  /** Gives 0 for a property that is registered now, or the number of what is wrong. */
  cssRegisterProperty(name: string, syntax: string, inherits: boolean, initialValue?: string): number;
};

/** By the numbers of vellium-types' `RegistrationError`. */
const registrationErrors = [
  "", "Custom property names must start with '--'.", "The name provided has already been registered.",
  "The syntax provided is not a valid custom property syntax.", "An initial value must be provided if the syntax is not '*'",
  "The initial value provided does not parse for the given syntax.", "The initial value provided is not computationally independent.",
];
const REGISTERED = 2;

/** Installs the CSS namespace and the Custom Highlight API behind `CSS.highlights`. */
export function installCSSNamespace(global: Record<PropertyKey, unknown>, host: Host): void {
  global.CSS = {
    escape: escapeIdentifier,
    supports(condition: string, value?: string): boolean {
      if (arguments.length === 0) throw new TypeError("CSS.supports requires a condition");
      return host.cssSupports(arguments.length === 1 ? String(condition) : `(${condition}: ${value})`);
    },
    registerProperty(definition: PropertyDefinition): void {
      const refused = "Failed to execute 'registerProperty' on 'CSS': ";
      if (arguments.length === 0) throw new TypeError(`${refused}1 argument required, but only 0 present.`);
      const { name, syntax = "*", inherits, initialValue } = definition ?? {};
      for (const [member, value] of Object.entries({ inherits, name })) {
        if (value === undefined) throw new TypeError(`${refused}Failed to read the '${member}' property from 'PropertyDefinition': Required member is undefined.`);
      }
      const problem = host.cssRegisterProperty(String(name), String(syntax), Boolean(inherits), initialValue === undefined ? undefined : String(initialValue));
      if (problem !== 0) throw new DOMException(refused + registrationErrors[problem], problem === REGISTERED ? "InvalidModificationError" : "SyntaxError");
    },
    highlights,
    ...unitFactories,
    [Symbol.toStringTag]: "CSS",
  };
  Object.assign(global, { Highlight, HighlightRegistry, CSSStyleValue, CSSNumericValue, CSSUnitValue });
}
