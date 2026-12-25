// SPDX-License-Identifier: MIT
// Keys that edit an editing host, with the events Chromium sends around each edit.

import { focusedElement } from "../document.js";
import type { Element } from "../document.js";
import { dispatchTrustedEvent, InputEvent } from "../events.js";
import type { KeyboardEvent } from "../events.js";
import type { HostOS } from "../navigator-identity.js";
import { releaseRange, StaticRange } from "../range.js";
import type { Range } from "../range.js";
import { documentSelection } from "../selection.js";
import { blockOf, documentClip } from "./copy.js";
import { deleteBeside, deleteSelection, deletionRange, keepTypingStyle, typingStyle } from "./delete.js";
import type { DeletionUnit } from "./delete.js";
import { recordEdit, replayHistory } from "./history.js";
import type { EditKind } from "./history.js";
import { editingState } from "./host.js";
import { insertLineBreak, insertText, typingRange } from "./insert.js";
import { editingKeybinding, historyKeybinding } from "./keybindings.js";
import type { EditingCommand } from "./keybindings.js";
import { revealMove } from "./movement.js";
import { insertParagraph } from "./paragraph.js";
import { insertAtSelection } from "./paste.js";
import { hasContent, isLineBreak, preservesSpaces } from "./text.js";

type Edit = {
  /** The edit's name, given the selection. */
  inputType(selection: Range): string;
  data: string | null;
  kind: EditKind;
  /** What the edit replaces, given the selection. */
  range(selection: Range): Range;
  /** Change the document. False when there was nothing to change. */
  apply(range: Range): boolean;
};

/** The selection's range while the host still has the focus and holds all of it. */
export function selectedRange(host: Element): Range | null {
  const clip = documentClip(host.ownerDocument);
  return host.isConnected && clip?.host === host && focusedElement(host.ownerDocument, false) === host ? clip.range : null;
}

export const isPlaintext = (host: Element): boolean => editingState(host) === "plaintext-only";

/** Scroll the host and the page so that the caret shows. */
export function revealCaret(host: Element): void {
  const { focusNode: node, focusOffset: offset } = documentSelection(host.ownerDocument);
  if (node === null || !host.contains(node)) return;
  try {
    revealMove(host, { node, offset, upstream: false });
  } catch {
    // A document without layout has nothing to scroll.
  }
}

/** Run one edit between its events. Returns whether a listener canceled it. */
function run(host: Element, { inputType, data, kind, range, apply }: Edit, time: number, scripted = false): boolean {
  // Ranges made here, which no script sees.
  const own: Range[] = [];
  const mine = (made: Range | null): Range | null => {
    if (made !== null) own.push(made);
    return made;
  };
  const selected = mine(selectedRange(host));
  if (selected === null) return false;
  try {
    const init = { inputType: inputType(selected), data, bubbles: true, composed: true };
    // Chromium sends no beforeinput for an edit that the page itself commands.
    if (!scripted && !dispatchTrustedEvent(host, new InputEvent("beforeinput", {
      ...init, cancelable: true, targetRanges: isPlaintext(host) ? [] : [new StaticRange(mine(range(selected))!)],
    }), time)) return true;
    // A listener may have moved the selection or ended editing.
    const live = mine(selectedRange(host));
    if (live === null || !recordEdit(host, kind, () => apply(mine(range(live))!))) return false;
    dispatchTrustedEvent(host, new InputEvent("input", init), time);
    revealCaret(host);
    return false;
  } finally {
    own.forEach(releaseRange);
  }
}

/** Type text over the selection. */
export function typeText(host: Element, text: string, time: number, scripted = false, allowed = () => true): boolean {
  const normalized = text.replace(/\r\n?/g, "\n");
  return run(host, {
    inputType: () => "insertText", data: text, kind: "insert", range: selection => typingRange(selection, host),
    apply(range) {
      if (!allowed() || normalized === "" && range.collapsed) return false;
      if (normalized === "") deleteSelection(range, host);
      else if (normalized.includes("\n")) return insertAtSelection(host, range, normalized, null, isPlaintext(host));
      else insertText(range, host, normalized);
      return true;
    },
  }, time, scripted);
}

/** An empty block goes if it is all there is. Otherwise it stays, since it has nowhere to join. */
function removeEmptyBlock(host: Element, range: Range): boolean {
  const block = blockOf(range.startContainer, host);
  if (block === host || host.childNodes.length !== 1 || hasContent(block) && !(block.childNodes.length === 1 && isLineBreak(block.firstChild)) ||
      /^(li|t[dh])$/.test(block.localName)) return false;
  block.remove();
  return true;
}

const units: Record<string, DeletionUnit> = { Content: "character", Word: "word", SoftLine: "lineboundary" };

/** Run the edit a key or a command names. */
export function runCommand(host: Element, command: EditingCommand, time: number, scripted = false): boolean {
  const deletion = /^delete(Content|Word|SoftLine)(Backward|Forward)$/.exec(command);
  if (deletion !== null) {
    const forward = deletion[2] === "Forward";
    const kind = deletion[1] !== "Content" ? "erase" : forward ? "deleteForward" : "delete";
    return run(host, {
      // Whatever the key, a selection is content.
      inputType: selection => selection.collapsed ? command : `deleteContent${deletion[2]}`, data: null, kind,
      range: selection => selection.collapsed ?
        deletionRange(host, [selection.startContainer, selection.startOffset], units[deletion[1]], forward) : selection,
      apply(range) {
        if (range.collapsed) return !forward && removeEmptyBlock(host, range);
        const beside = documentSelection(host.ownerDocument).isCollapsed ? deleteBeside(range, host, forward) : null;
        if (beside !== null) return beside;
        deleteSelection(range, host);
        return true;
      },
    }, time, scripted);
  }
  const plaintext = isPlaintext(host);
  const lineBreak = plaintext || command === "insertLineBreak";
  return run(host, {
    inputType: () => lineBreak ? "insertLineBreak" : command, data: null, kind: "insert", range: selection => typingRange(selection, host),
    apply(range) {
      if (!range.collapsed) deleteSelection(range, host);
      const styles = typingStyle(host);
      if (lineBreak) insertLineBreak(host, plaintext || preservesSpaces(documentSelection(host.ownerDocument).anchorNode!));
      else insertParagraph(host);
      keepTypingStyle(host, styles);
      return true;
    },
  }, time, scripted);
}

/**
 * The editing default of a keydown in a focused host, whose printable text is
 * `text`: whether it was canceled, or null when the key does not edit.
 */
export function editingKey(host: Element, os: HostOS, event: KeyboardEvent, text: string | null, time: number): boolean | null {
  if (event.type !== "keydown" || event.isComposing) return null;
  const history = historyKeybinding(os, event);
  if (history !== null) {
    const canceled = replayHistory(host, history === "redo", time);
    revealCaret(host);
    return canceled;
  }
  const command = editingKeybinding(os, event);
  if (command !== null) return runCommand(host, command, time);
  return text === null ? null : typeText(host, text, time);
}
