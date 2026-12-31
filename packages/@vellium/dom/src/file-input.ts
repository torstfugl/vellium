// SPDX-License-Identifier: MIT
// The button of a file input and the name beside it, and the files dropped on it.

import { disabledControl, HTMLElement, HTMLInputElement, implementsNode, pickFile } from "./document.js";
import type { Element } from "./document.js";
import { inputControl } from "./input-controls.js";

const parts = new WeakMap<Element, { button: HTMLElement; name: HTMLElement }>();

/** What a file input says about its files. */
export function fileText(input: HTMLInputElement): string {
  const files = input.files!;
  return files.length === 0 ? "No file chosen" : files.length === 1 ? files[0].name : `${files.length} files`;
}

inputControl(["file"], {
  watches: new Set(["type", "multiple", "disabled"]),
  build(input, part) {
    const container = part("-vellium-file", null);
    part("-vellium-file-space", container);
    const button = part("-webkit-file-upload-button", container, "button");
    button.setAttribute("type", "button");
    parts.set(input, { button, name: part("-vellium-file-name", container, "span") });
    return container;
  },
  sync(input) {
    const { button, name } = parts.get(input)!;
    button.toggleAttribute("disabled", disabledControl(input));
    button.textContent = input.multiple ? "Choose Files" : "Choose File";
    name.textContent = fileText(input);
  },
  dropped(input) { parts.delete(input); },
  open: pickFile,
});

/** The file input that takes a number of files dropped on an element, if there is one. */
export function dropTarget(chain: readonly Element[], count: number): HTMLInputElement | null {
  const input = chain.find((element): element is HTMLInputElement => implementsNode(element, HTMLInputElement));
  return input?.type === "file" && !disabledControl(input) && (count === 1 || input.multiple) ? input : null;
}
