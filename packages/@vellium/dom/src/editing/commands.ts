// SPDX-License-Identifier: MIT
// The execCommand names that edit the text at the selection.

import type { Element } from "../document.js";
import type { EditingCommand } from "./keybindings.js";
import { runCommand, selectedRange, typeText } from "./typing.js";

export type TextCommand = {
  inputType: EditingCommand | "insertText";
  /** The key that does the same in a text control. */
  key: string;
};

/** Null for a name that is not one of these. */
export function textCommand(commandId: string): TextCommand | null {
  switch (String(commandId).toLowerCase()) {
    case "inserttext": return { inputType: "insertText", key: "" };
    case "delete": return { inputType: "deleteContentBackward", key: "Backspace" };
    case "forwarddelete": return { inputType: "deleteContentForward", key: "Delete" };
    case "insertparagraph": return { inputType: "insertParagraph", key: "Enter" };
    case "insertlinebreak": return { inputType: "insertLineBreak", key: "Enter" };
    default: return null;
  }
}

/** Run a command in a focused editing host. False where it has no selection to act on. */
export function runTextCommand(host: Element, { inputType }: TextCommand, value: string, time: number): boolean {
  if (selectedRange(host) === null) return false;
  if (inputType === "insertText") typeText(host, value, time, true);
  else runCommand(host, inputType, time, true);
  return true;
}
