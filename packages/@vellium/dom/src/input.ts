// SPDX-License-Identifier: MIT

import { DragController, dragSource } from "./drag.js";
import { beginDocumentPress, updateDocumentPress } from "./editing/pointer.js";
import type { DocumentPress } from "./editing/pointer.js";
import { selectionDragAt } from "./editing/drop.js";
import { editingHostFor, isEditable, isEditingHost } from "./editing/host.js";
import { extendingSelection } from "./selection.js";
import { placeInWindow, scrollToPointer } from "./scroll.js";
import { frameJobs } from "./timing.js";
import { closeStep } from "./editing/history.js";
import { movementKeybinding } from "./editing/keybindings.js";
import { endsTyping } from "./editing/movement.js";
import { editingKey } from "./editing/typing.js";
import { scrollByKey } from "./keyboard-scroll.js";
import { closePopup, pointerInPopup, popupIn } from "./control-popup.js";
import { controlOf } from "./input-controls.js";
import { dragListBox, listBoxAround, pressListBox, releaseListBox } from "./list-box.js";
import { disabledRow, openList } from "./select-list.js";
import { openSuggestions } from "./suggestions.js";
import { dragSlider, pressSlider, releaseSlider } from "./range-input.js";
import type { SliderDrag } from "./range-input.js";
import { dragGrip, pressGrip } from "./resize.js";
import type { GripDrag } from "./resize.js";
import { documentSelection, moveDocumentSelection, selectionMoves } from "./selection.js";
import type { DragHost } from "./drag.js";
import {
  beginPointerSelection, changeStateChain, connectedInputTarget, dismissModal, disabledControl, Document, documentJournal, Element, elementChain, flatTreeContains, hasLayout, nativeRead, pointedAt,
  flushDocument, focusedElement, focusFromPointer, HTMLElement, HTMLInputElement, HTMLSelectElement, implementsNode, inputComposition, isComposing, keyboardDefault, nodeId, noteKeyboardModality, startTabAt,
  textControl,
  onInputDetach, onInputWindowBlur, popoverHooks, shadowIncludingContains, pressedOnSelection, spaceActivates, SVGElement, updatePointerSelection, endPointerSelection,
} from "./document.js";
import type { ImeKind, PointerSelection } from "./document.js";
import {
  dispatchTrustedEvent, DOMException, KeyboardEvent, MouseEvent, PointerEvent, runNativeTask, setPointerSamples, setTaskCheckpoint, WheelEvent,
} from "./events.js";
import type { KeyboardInit, MouseInit } from "./events.js";
import { noteUserActivation } from "./activation.js";
import type { FileInfo } from "./disk.js";
import { ElementState } from "./journal.js";
import { shared } from "./related-realms.js";

type Modifiers = { altKey: boolean; ctrlKey: boolean; metaKey: boolean; shiftKey: boolean };
type ScreenPoint = { screenX?: number; screenY?: number };
type Sample = ScreenPoint & { x: number; y: number; pressure: number; time: number };
type PointerFields = Modifiers & Omit<Sample, "time"> & {
  pointerId: number; pointerType: "mouse" | "pen" | "touch"; isPrimary: boolean;
  button: number; buttons: number; samples: Sample[]; boundaryUpdate: boolean; scrollbar?: boolean;
  clickCount?: number | null;
};
type KeyFields = Modifiers & { key: string; code: string; location: number; repeat: boolean; isComposing: boolean;
  /** Several characters from one press, such as a dead key that does not go with this one. */
  text?: string };
type WheelFields = Modifiers & ScreenPoint & { x: number; y: number; deltaX: number; deltaY: number; deltaZ: number; deltaMode: number };
type DropFields = Modifiers & ScreenPoint & {
  kind: "hover" | "enter" | "over" | "leave" | "drop";
  x: number;
  y: number;
  mimes?: string[];
  files?: FileInfo[];
};
type InputMessage = { id: number; target: number; related: number; time: number; cancelable: boolean } & (
  { type: "pointerdown" | "pointerup" | "pointermove" | "pointercancel"; fields: PointerFields } |
  { type: "keydown" | "keyup"; fields: KeyFields } |
  { type: "wheel"; fields: WheelFields } |
  { type: "ime"; fields: { kind: ImeKind; text: string; selection: [number, number] | null } } |
  { type: "drop"; fields: DropFields }
);
type ClickPress = { target: Element; button: number; x: number; y: number; time: number; detail: number; modifiers: number };
type Pointer = {
  hover: Element[];
  /** What the pointer was on is gone, and `hover` starts with its parent. */
  hoverRemoved: boolean;
  /** Of its last event. */
  fields: PointerFields | null;
  active: Element[];
  down: Element | null;
  clickPress: ClickPress | null;
  /** The press of a non-primary button, which an auxclick completes. */
  auxPress: ClickPress | null;
  selection: PointerSelection | DocumentPress | null;
  slider: SliderDrag | null;
  grip: GripDrag | null;
  listBox: HTMLSelectElement | null;
  /** The press landed on selected text, which keeps its selection until the release. */
  onSelection: boolean;
  buttons: number;
  suppressMouse: boolean;
  scrollbar: boolean;
  capture: Element | null;
  pendingCapture: Element | null;
  /** Where the drag of a selection began to move, whose surroundings scroll at their edges. */
  scrolls: Element | null;
  /** The last position this pointer reported, for movementX and movementY. */
  last: { x: number; y: number } | null;
};

const controllers = new WeakMap<Document, InputController>();
const dragImageHosts = shared(
  "dragImageHosts",
  () => new WeakMap<Document, (nodeId: number, x: number, y: number, pointerX: number, pointerY: number) => void>(),
);
const CONTEXT_MENU_BUTTON = 2;
// Chromium's desktop repeated-click window and per-axis movement tolerance.
const DOUBLE_CLICK_MS = 500;
const DOUBLE_CLICK_TOLERANCE = 2;
const pointerEvents = { bubbles: true, cancelable: true, composed: true };

/** The pixels that the host scrolls for a notch of a wheel, by system. */
const NOTCH = { windows: 100, macos: 40 } as const, NOTCH_ELSEWHERE = 53;
const notches = ({ deltaX, deltaY }: WheelFields, os: string | undefined) => {
  const factor = -120 / (NOTCH[os as keyof typeof NOTCH] ?? NOTCH_ELSEWHERE);
  return { wheelDeltaX: Math.round(deltaX * factor), wheelDeltaY: Math.round(deltaY * factor) };
};

/** As in Chromium, a disabled option or group gets no mouse events either. */
const takesNoPress = (element: Element) => disabledControl(element) || disabledRow(element);

class InputController {
  readonly pointers = new Map<number, Pointer>();
  #spaceChain: Element[] = [];
  #lastClick: ClickPress | null = null;
  #pressed: Element | null = null;
  #altGraph = false;
  #taken: string | null = null;
  #autoscroll: ((time: number) => void) | null = null;

  readonly drag: DragController;

  constructor(readonly document: Document, readonly os: string | undefined, dragHost: DragHost) {
    this.drag = new DragController(document, dragHost);
    onInputWindowBlur(document, () => {
      this.#altGraph = false;
      closePopup(undefined, undefined, document);
    });
    onInputDetach(document, child => {
      const popup = popupIn(document);
      if (popup !== undefined && shadowIncludingContains(child, popup.owner)) closePopup(popup.owner);
      const hover = this.chain("hover");
      const active = this.chain("active");
      // A detached subtree takes its shadow trees with it.
      const contains = (node: Element) => shadowIncludingContains(child, node);
      if (this.#spaceChain[0] !== undefined && contains(this.#spaceChain[0])) this.#spaceChain = [];
      if (this.#lastClick !== null && contains(this.#lastClick.target)) this.#lastClick = null;
      if (this.#pressed !== null && contains(this.#pressed)) this.#pressed = null;
      for (const pointer of this.pointers.values()) {
        if (pointer.hover[0] !== undefined && contains(pointer.hover[0])) {
          pointer.hover = pointer.hover.filter(node => !contains(node));
          pointer.hoverRemoved = true;
          if (implementsNode(pointer.hover[0], SVGElement)) this.hoverAgain(pointer);
        }
        if (pointer.down !== null && contains(pointer.down)) {
          pointer.down = null;
          pointer.clickPress = null;
          pointer.active = [];
        }
        if (pointer.auxPress !== null && contains(pointer.auxPress.target)) pointer.auxPress = null;
        if (pointer.pendingCapture !== null && contains(pointer.pendingCapture)) pointer.pendingCapture = null;
        if (pointer.selection !== null && contains("control" in pointer.selection ? pointer.selection.control : pointer.selection.target)) pointer.selection = pointer.scrolls = null;
      }
      changeStateChain(hover, this.chain("hover"), ElementState.Hover);
      changeStateChain(active, this.chain("active"), ElementState.Active);
    });
  }

  chain(kind: "hover" | "active"): Element[] {
    const elements = [...this.pointers.values()].flatMap(pointer => pointer[kind]);
    if (kind === "active") elements.push(...this.#spaceChain);
    return [...new Set(elements)];
  }

  active(pointer: Pointer, target: Element | null): void {
    const previous = this.chain("active");
    pointer.active = elementChain(target);
    changeStateChain(previous, this.chain("active"), ElementState.Active);
  }

  hover(pointer: Pointer, target: Element | null, fields: PointerFields, time: number, related: Element | null = null): void {
    const previous = pointer.hover;
    const removed = pointer.hoverRemoved;
    pointer.hoverRemoved = false;
    if (!removed && (previous[0] ?? null) === target) return;
    const next = elementChain(target);
    const all = this.chain("hover");
    pointer.hover = next;
    changeStateChain(all, this.chain("hover"), ElementState.Hover);

    const left = previous.filter(node => !next.includes(node));
    const entered = next.filter(node => !previous.includes(node)).reverse();
    const old = previous[0] ?? null;
    const mouse = fields.isPrimary && fields.pointerType !== "touch";
    const base = { ...mouseInit(fields, this.document), ...pointerEvents, button: fields.button };
    const out = { ...base, relatedTarget: target };
    const over = { ...base, relatedTarget: old ?? related };
    const direct = { bubbles: false, cancelable: false, composed: false };
    if (old?.isConnected) {
      if (!removed) dispatchTrustedEvent(old, new PointerEvent("pointerout", out), time);
      for (const node of left) {
        dispatchTrustedEvent(node, new PointerEvent("pointerleave", { ...out, ...direct }), time);
      }
    }
    if (target?.isConnected) {
      dispatchTrustedEvent(target, new PointerEvent("pointerover", over), time);
      for (const node of entered) {
        dispatchTrustedEvent(node, new PointerEvent("pointerenter", { ...over, ...direct }), time);
      }
    }
    if (!mouse) return;
    if (old?.isConnected) {
      if (!removed) dispatchTrustedEvent(old, new MouseEvent("mouseout", { ...out, button: 0 }), time);
      for (const node of left) {
        dispatchTrustedEvent(node, new MouseEvent("mouseleave", { ...out, ...direct, button: 0 }), time);
      }
    }
    if (target?.isConnected) {
      dispatchTrustedEvent(target, new MouseEvent("mouseover", { ...over, button: 0 }), time);
      for (const node of entered) {
        dispatchTrustedEvent(node, new MouseEvent("mouseenter", { ...over, ...direct, button: 0 }), time);
      }
    }
  }

  /**
   * Finds what is under a pointer that rests where a part of an SVG went. The
   * window sees the SVG as one box, so it does not tell of another part there.
   */
  hoverAgain(pointer: Pointer): void {
    const { fields } = pointer;
    if (fields === null) return;
    const job = (time: number) => {
      frameJobs.delete(job);
      // It moved since, or something else happened to it.
      if (pointer.fields !== fields || this.pointers.get(fields.pointerId) !== pointer) return;
      const target = this.under(fields);
      if (target !== null) this.hover(pointer, target, fields, time);
    };
    frameJobs.add(job);
  }

  capture(pointer: Pointer, fields: PointerFields, time: number): void {
    const before = pointer.capture;
    const next = pointer.pendingCapture?.isConnected ? pointer.pendingCapture : null;
    if (before === next) return;
    pointer.capture = next;
    pointer.pendingCapture = next;
    const init = { ...mouseInit(fields, this.document), bubbles: true, composed: true, button: fields.button };
    if (before !== null) {
      dispatchTrustedEvent(before.isConnected ? before : this.document, new PointerEvent("lostpointercapture", init), time);
    }
    if (next?.isConnected) dispatchTrustedEvent(next, new PointerEvent("gotpointercapture", init), time);
  }

  beginClick(target: Element | null, fields: PointerFields, time: number): ClickPress | null {
    const previous = this.#lastClick;
    this.#lastClick = null;
    if (target === null) return null;
    const { x, y, button } = fields;
    const modifiers = Number(fields.ctrlKey) | Number(fields.shiftKey) << 1 |
      Number(fields.altKey) << 2 | Number(fields.metaKey) << 3;
    const repeated = fields.clickCount == null && previous !== null && previous.target === target && previous.button === button &&
      previous.modifiers === modifiers && time >= previous.time && time - previous.time <= DOUBLE_CLICK_MS &&
      Math.abs(previous.x - x) <= DOUBLE_CLICK_TOLERANCE && Math.abs(previous.y - y) <= DOUBLE_CLICK_TOLERANCE;
    const detail = fields.clickCount ?? (repeated ? Math.min(previous.detail + 1, 3) : 1);
    return { target, button, x, y, time, modifiers, detail };
  }

  /** Another button moves the focus and the caret too, but leaves the selection it presses on. */
  pressAside(target: Element, { x, y }: PointerFields, time: number): void {
    const { document, os } = this;
    focusFromPointer(document, target, time, true, { x, y });
    if (elementChain(target).some(element => /^(input|textarea|select)$/.test(element.localName))) {
      if (!pressedOnSelection(document, x, y)) beginPointerSelection(document, target, x, y, 1, false);
    } else if (selectionDragAt(document, x, y) === null) beginDocumentPress(document, target, x, y, 1, false, os, time);
  }

  /** A drag started: the pointer's own gesture ends with pointercancel. */
  cancelForDrag(pointer: Pointer, fields: PointerFields, time: number): void {
    const target = pointer.capture?.isConnected ? pointer.capture : pointer.down;
    if (target?.isConnected) {
      dispatchTrustedEvent(target, new PointerEvent("pointercancel", {
        ...mouseInit(fields, this.document), bubbles: true, cancelable: false, composed: true, button: -1,
      }), time);
    }
    this.active(pointer, null);
    pointer.selection = pointer.scrolls = null;
    pointer.pendingCapture = null;
    this.capture(pointer, fields, time);
    pointer.down = null;
    pointer.clickPress = null;
    pointer.suppressMouse = false;
  }

  dispatchPointer(type: "pointerdown" | "pointerup" | "pointermove" | "pointercancel",
    hit: Element | null, stale: boolean, related: Element | null, fields: PointerFields, time: number): boolean {
    const id = fields.pointerId;
    let pointer = this.pointers.get(id);
    if (pointer === undefined) {
      if (stale || type === "pointercancel" || type === "pointerup") return false;
      pointer = { hover: [], hoverRemoved: false, active: [], down: null, clickPress: null, auxPress: null, selection: null, slider: null, grip: null, listBox: null, buttons: 0,
        onSelection: false, suppressMouse: false, scrollbar: false, capture: null, pendingCapture: null, scrolls: null, last: null, fields: null };
      this.pointers.set(id, pointer);
    }
    if (stale && type !== "pointerup" && type !== "pointercancel") return false;
    pointer.fields = fields;

    if (fields.boundaryUpdate) {
      this.capture(pointer, fields, time);
      const target = pointer.capture?.isConnected ? pointer.capture : hit;
      this.hover(pointer, target, fields, time, related);
      if (pointer.hover.length === 0 && pointer.buttons === 0 && pointer.pendingCapture === null) this.pointers.delete(id);
      return false;
    }

    // A drag in progress takes the primary mouse pointer's moves and release.
    if (this.drag.dragging && fields.isPrimary && fields.pointerType === "mouse") {
      const dragInit = mouseInit(fields, this.document);
      pointer.buttons = fields.buttons;
      pointer.last = { x: fields.x, y: fields.y };
      if (type === "pointermove") this.drag.move(hit, dragInit, id, () => {}, time);
      else if (type === "pointerup") this.drag.release(dragInit, time);
      else if (type === "pointercancel") this.drag.cancel(dragInit, false, time);
      if (type !== "pointermove") {
        this.hover(pointer, hit?.isConnected ? hit : null, fields, time);
        if (pointer.hover.length === 0 && pointer.buttons === 0) this.pointers.delete(id);
      }
      return true;
    }
    if ((type === "pointerup" || type === "pointercancel") && fields.isPrimary && this.drag.takeRelease()) {
      pointer.buttons = fields.buttons;
      this.hover(pointer, hit?.isConnected ? hit : null, fields, time);
      if (pointer.hover.length === 0 && pointer.buttons === 0) this.pointers.delete(id);
      return true;
    }
    if (type === "pointermove" && fields.isPrimary && fields.pointerType === "mouse" && (fields.buttons & 1) !== 0 &&
        this.drag.move(hit, mouseInit(fields, this.document), id, () => this.cancelForDrag(pointer!, fields, time), time)) {
      pointer.last = { x: fields.x, y: fields.y };
      return true;
    }

    const touch = fields.pointerType === "touch";
    const pressed = type === "pointerdown";
    const released = type === "pointerup" || type === "pointercancel";
    const controlClick = this.os === "macos" && fields.pointerType === "mouse" &&
      fields.button === 0 && fields.ctrlKey && !fields.altKey && !fields.metaKey;
    if (pressed) pointer.scrollbar = fields.scrollbar === true;
    if (pressed) this.#pressed = hit;
    pointer.buttons = fields.buttons;
    this.capture(pointer, fields, time);
    const captured = pointer.capture;
    if (type !== "pointercancel") this.hover(pointer, captured ?? hit, fields, time, related);
    const target = captured?.isConnected ? captured : hit?.isConnected ? hit : null;
    const init = mouseInit(fields, this.document);
    const origin = pointer.last ?? { x: fields.x, y: fields.y };
    const movement = type === "pointermove" ? movementFrom(origin, fields) : {};
    if (type !== "pointercancel") pointer.last = { x: fields.x, y: fields.y };
    if (pressed && fields.isPrimary && fields.pointerType === "mouse") {
      const press = pointer.scrollbar ? null : this.beginClick(target, fields, time);
      if (fields.button === 0) pointer.clickPress = controlClick ? null : press;
      else pointer.auxPress = press;
    }
    const press = fields.button === 0 ? pointer.clickPress : pointer.auxPress?.button === fields.button ? pointer.auxPress : null;
    const detail = fields.clickCount ?? press?.detail ?? 1;
    // A drag takes the release that would have cleared this.
    if (pressed && fields.button === 0) pointer.onSelection = false;
    if (pressed && fields.button === 0 && !controlClick) {
      pointer.down = pointer.scrollbar ? null : target;
      this.active(pointer, pointer.down);
      if (touch) pointer.pendingCapture = target;
    } else if (released) {
      this.active(pointer, null);
    }

    let canceled = false;
    if (target !== null) {
      const event = new PointerEvent(type, {
        ...init, ...pointerEvents, ...movement, cancelable: type !== "pointercancel", button: fields.button,
      });
      if (type === "pointermove") {
        let previous = origin;
        // A move that was not merged with others is its own only sample.
        const samples = fields.samples.length > 0 ? fields.samples :
          [{ x: fields.x, y: fields.y, screenX: fields.screenX, screenY: fields.screenY, pressure: fields.pressure, time }];
        setPointerSamples(event, samples.map(sample => {
          const coalesced = new PointerEvent(type, {
            ...init, clientX: sample.x, clientY: sample.y, screenX: sample.screenX ?? sample.x, screenY: sample.screenY ?? sample.y, pressure: sample.pressure,
            ...movementFrom(previous, sample), button: fields.button,
          });
          previous = sample;
          return coalesced;
        }), samples.map(sample => sample.time), target);
      }
      canceled = !dispatchTrustedEvent(target, event, time);
    }
    // A press is noted now; a release dismisses popovers below, after mouseup and before click.
    if (pressed && fields.isPrimary) popoverHooks.pointer(this.document, type as "pointerdown", target ?? this.document);
    if (pressed && fields.isPrimary) pointer.suppressMouse = canceled;
    const mouse = fields.isPrimary && !pointer.suppressMouse;
    const disabled = target !== null && elementChain(target).some(takesNoPress);
    if (target !== null && mouse && type === "pointermove" && !touch) {
      canceled = !dispatchTrustedEvent(target, new MouseEvent("mousemove", { ...init, ...pointerEvents, ...movement, button: 0 }), time) || canceled;
    }
    let gripped = pressed && !touch && mouse && !pointer.scrollbar && fields.button === 0 && !controlClick;
    if (target !== null && !disabled && mouse && (pressed && !touch || type === "pointerup" && touch && pointer.down !== null)) {
      const allowed = dispatchTrustedEvent(target, new MouseEvent("mousedown", { ...init, ...pointerEvents, detail,
        button: touch ? 0 : fields.button, buttons: touch ? 1 : fields.buttons,
      }), time);
      gripped &&= allowed;
      if (gripped) pointer.grip = pressGrip(target, fields.x, fields.y);
      if (allowed && pointer.grip === null && !pointer.scrollbar && fields.button === 0 && !controlClick && target.isConnected) {
        if (fields.shiftKey) extendingSelection(this.document, () => focusFromPointer(this.document, target, time));
        else focusFromPointer(this.document, target, time, true, fields);
        // A press on a draggable source arms a drag instead of a text selection.
        const carried = touch || !fields.isPrimary || fields.shiftKey || detail !== 1 || dragSource(target) !== null ? null :
          selectionDragAt(this.document, fields.x, fields.y);
        if (!touch && fields.isPrimary) this.drag.arm(target, fields.x, fields.y, id, carried);
        pointer.onSelection = carried !== null;
        pointer.slider = fields.isPrimary ? pressSlider(elementChain(target), fields.x, time) : null;
        const focused = focusedElement(this.document, false);
        if (fields.isPrimary && focused !== null && implementsNode(focused, HTMLInputElement) && elementChain(target).includes(focused)) {
          controlOf(focused)?.pressed?.(focused, elementChain(target), time);
          if (focused.hasAttribute("list")) openSuggestions(focused, time);
        }
        if (fields.isPrimary && focused !== null && implementsNode(focused, HTMLSelectElement) && elementChain(target).includes(focused)) openList(focused, time);
        if (fields.isPrimary) pointer.listBox = pressListBox(elementChain(target), fields, touch, this.os === "macos");
        if (!touch && pointer.slider === null && dragSource(target) === null && carried === null) {
          pointer.selection = beginPointerSelection(this.document, target, fields.x, fields.y, detail, fields.shiftKey);
          if (pointer.selection === null && !elementChain(target).some(el =>
            el.localName === "button" || el.localName === "input" || el.localName === "textarea" || el.localName === "select")) {
            pointer.selection = beginDocumentPress(this.document, target, fields.x, fields.y, detail, fields.shiftKey, this.os, time);
          }
        }
      } else if (fields.button === 0) {
        this.drag.disarm();
      } else if (allowed && !pointer.scrollbar && !touch && fields.isPrimary && target.isConnected) {
        this.pressAside(target, fields, time);
      }
      canceled ||= !allowed;
    } else if (target !== null && pressed && mouse && !touch && !pointer.scrollbar) {
      // A disabled field gets no mouse events and can still be resized. The press moves the focus all the same.
      if (gripped) pointer.grip = pressGrip(target, fields.x, fields.y);
      if (pointer.grip === null) focusFromPointer(this.document, target, time);
      // A press on a disabled option selects nothing, but a drag from there on does.
      if (fields.isPrimary && fields.button === 0) pointer.listBox = listBoxAround(elementChain(target))?.select ?? null;
    }
    if (pressed && canceled && !touch && target?.isConnected) startTabAt(this.document, target);
    // Windows opens the context menu on release. macOS also recognizes a
    // Control-primary press and keeps its original button and modifier fields.
    if (pressed && this.os !== "windows" && (controlClick || fields.button === CONTEXT_MENU_BUTTON)) {
      canceled = this.contextMenu(target, captured, disabled, fields, init, time) || canceled;
    }
    if (target !== null && type === "pointerup" && !disabled && mouse) {
      canceled = !dispatchTrustedEvent(target, new MouseEvent("mouseup", { ...init, ...pointerEvents, detail, button: fields.button }), time) || canceled;
    }
    if (type === "pointerup" && fields.isPrimary) popoverHooks.pointer(this.document, "pointerup", target ?? this.document);
    if (type === "pointermove" && mouse && pointer.grip !== null) dragGrip(pointer.grip, fields.x, fields.y);
    if (type === "pointermove" && mouse && pointer.slider !== null) dragSlider(pointer.slider, fields.x, time);
    if (type === "pointermove" && mouse && pointer.listBox !== null) {
      dragListBox(pointer.listBox, elementChain(target));
      pointer.scrolls ??= pointer.listBox;
      this.autoscroll(pointer);
    }
    if (type === "pointermove" && mouse && (fields.buttons & 1) !== 0 && pointer.selection !== null) {
      this.select(pointer.selection, pointer.capture ?? hit, fields, time);
      pointer.scrolls ??= pointer.capture ?? hit ?? this.document.documentElement;
      this.autoscroll(pointer);
    }
    if (released) {
      if (fields.isPrimary) this.drag.disarm();
      if (pointer.slider !== null) releaseSlider(pointer.slider, time);
      const listBox = type === "pointerup" && fields.button === 0 ? pointer.listBox : null;
      // As in Chromium, a release beside its options counts after the click.
      const onListBox = listBox !== null && !disabled && elementChain(target).includes(listBox);
      if (onListBox) releaseListBox(listBox, time);
      pointer.slider = null;
      pointer.grip = null;
      if (fields.button === 0) pointer.listBox = null;
      const selected = pointer.selection;
      pointer.selection = pointer.scrolls = null;
      pointer.pendingCapture = null;
      this.capture(pointer, fields, time);
      if (type === "pointerup" && fields.button === 0 && fields.isPrimary && target?.isConnected && pointer.down?.isConnected) {
        const clickTarget = captured === target ? target : elementChain(target).find(node => flatTreeContains(node, pointer.down!));
        if (clickTarget !== undefined && !elementChain(clickTarget).some(takesNoPress)) {
          const press = pointer.clickPress;
          const count = fields.clickCount ?? (press?.target === clickTarget ? detail : 1);
          const clickInit = { ...init, ...pointerEvents, button: 0, detail: count };
          if (press !== null) this.#lastClick = { ...press, target: clickTarget, detail: count };
          canceled = !dispatchTrustedEvent(clickTarget, new PointerEvent("click", clickInit), time) || canceled;
          if (count === 2 && clickTarget.isConnected) {
            canceled = !dispatchTrustedEvent(clickTarget, new MouseEvent("dblclick", clickInit), time) || canceled;
          }
        }
      }
      if (listBox !== null && !onListBox) releaseListBox(listBox, time);
      if (selected !== null && "control" in selected) endPointerSelection(selected);
      // A click on selected text that dragged nothing puts the caret there.
      if (type === "pointerup" && pointer.onSelection && fields.button === 0 && pointer.down?.isConnected) {
        if (editingHostFor(pointer.down) === null) documentSelection(this.document).removeAllRanges();
        else beginDocumentPress(this.document, pointer.down, fields.x, fields.y, 1, false, this.os, time);
      }
      if (fields.button === 0) pointer.onSelection = false;
      const aux = pointer.auxPress;
      if (type === "pointerup" && fields.button !== 0 && fields.isPrimary && aux?.button === fields.button &&
          target?.isConnected && aux.target.isConnected && !disabled) {
        const auxTarget = captured === target ? target : elementChain(target).find(node => flatTreeContains(node, aux.target));
        if (auxTarget !== undefined && !elementChain(auxTarget).some(takesNoPress)) {
          const count = fields.clickCount ?? aux.detail;
          this.#lastClick = { ...aux, target: auxTarget, detail: count };
          canceled = !dispatchTrustedEvent(auxTarget, new PointerEvent("auxclick", {
            ...init, ...pointerEvents, button: fields.button, detail: count,
          }), time) || canceled;
        }
      }
      if (type === "pointerup" && aux?.button === fields.button || type === "pointercancel") pointer.auxPress = null;
      if (type === "pointerup" && this.os === "windows" && fields.button === CONTEXT_MENU_BUTTON) {
        canceled = this.contextMenu(target, captured, disabled, fields, init, time) || canceled;
      }
      pointer.down = null;
      pointer.scrollbar = false;
      pointer.clickPress = null;
      pointer.suppressMouse = false;
      if (touch || type === "pointercancel") this.hover(pointer, null, fields, time);
      // What the click took away leaves the pointer in what was around it, until the next frame finds what is there.
      else this.hover(pointer, hit === null || hit.isConnected ? hit : pointer.hover[0] ?? null, fields, time);
    }
    if (pointer.hover.length === 0 && pointer.buttons === 0 && pointer.pendingCapture === null) this.pointers.delete(id);
    return canceled;
  }

  select(selection: PointerSelection | DocumentPress, hit: Element | null, { x, y }: { x: number; y: number }, time: number): void {
    if ("control" in selection) updatePointerSelection(selection, x, y);
    else updateDocumentPress(selection, hit, x, y, time);
  }

  /** Scrolls in every frame while a drag of a selection stays at or past an edge, and selects what comes in text. */
  autoscroll(pointer: Pointer): void {
    if (this.#autoscroll !== null) frameJobs.delete(this.#autoscroll);
    const from = placeInWindow(this.document);
    // The move itself selected up to the pointer.
    let selected = true;
    const job = (time: number) => {
      const { selection, scrolls, last } = pointer;
      if ((selection ?? pointer.listBox) !== null && scrolls?.isConnected && last !== null) {
        // A frame that a page scrolled moves below the pointer.
        const now = placeInWindow(this.document);
        const at = { x: last.x + from.x - now.x, y: last.y + from.y - now.y };
        if (!selected && selection !== null) this.select(selection, pointer.capture ?? this.under(at), at, time);
        selected = false;
        if (scrollToPointer(scrolls, at.x, at.y)) return;
      }
      frameJobs.delete(job);
      this.#autoscroll = null;
    };
    this.#autoscroll = job;
    frameJobs.add(job);
  }

  /** The element at a point as the page is now, which only the engine knows. */
  under({ x, y }: { x: number; y: number }): Element | null {
    if (!hasLayout(this.document)) return null;
    const hits = nativeRead(this.document, 21, { x, y }) as number[];
    const node = hits.length === 0 ? null : connectedInputTarget(this.document, hits[0]);
    return implementsNode(node, Element) ? node : node?.parentElement ?? this.document.documentElement;
  }

  /**
   * A canceled pointerdown suppresses compatibility mouse events but does not gate contextmenu. The event goes to what is
   * there after those, as a press can close a menu that lets nothing through.
   */
  contextMenu(target: Element | null, captured: Element | null, disabled: boolean, fields: PointerFields, init: ReturnType<typeof mouseInit>, time: number): boolean {
    const under = captured === null ? this.under(fields) : null;
    if (under !== null && under !== target) {
      target = under;
      disabled = elementChain(target).some(takesNoPress);
    }
    if (!target?.isConnected || disabled || !fields.isPrimary || fields.pointerType === "touch") {
      return false;
    }
    return !dispatchTrustedEvent(target, new PointerEvent("contextmenu", { ...init, ...pointerEvents, button: fields.button }), time);
  }

  dispatch(message: InputMessage): boolean {
    const { time } = message;
    if (activates(message)) noteUserActivation(this.document);
    switch (message.type) {
      case "pointerdown": case "pointerup": case "pointermove": case "pointercancel": {
        const hit = pointedAt(this.document, message.target, message.fields);
        // Where nothing is, the root is. A pointer that leaves the window has no target either, but stays where it was.
        const { x, y, buttons, pointerId } = message.fields;
        const last = this.pointers.get(pointerId)?.last;
        const leaves = message.type === "pointermove" && buttons === 0 && last?.x === x && last.y === y;
        const root = message.target === 0 && !leaves && !message.fields.boundaryUpdate && message.type !== "pointercancel" ?
          this.document.documentElement : null;
        const target = implementsNode(hit, Element) ? hit : hit?.parentElement ?? root;
        const popup = popupIn(this.document);
        if (popup !== undefined && !message.fields.boundaryUpdate) {
          const primary = message.fields.isPrimary && message.fields.button <= 0;
          if (pointerInPopup(this.document, message.type, target, { x, y }, primary, time)) {
            const pointer = this.pointers.get(pointerId);
            if (pointer === undefined) return true;
            if (popup.content.list !== undefined) this.heldInList(pointer, message.type, message.fields, popup.told ? null : popup.owner);
            if (pointer.buttons === 0) this.hover(pointer, null, message.fields, time);
            return true;
          }
        }
        const previous = connectedInputTarget(this.document, message.related);
        return this.dispatchPointer(message.type, target, message.target !== 0 && hit === null,
          implementsNode(previous, Element) && previous !== target ? previous : null, message.fields, time);
      }
      case "wheel": {
        const target = pointedAt(this.document, message.target, message.fields);
        const popup = popupIn(this.document);
        if (target === null || popup?.box.contains(target)) return false;
        if (popup?.content.list !== undefined) {
          closePopup(undefined, time, this.document);
          if (popup.content.list.takesAll) return true;
        }
        const { x, y, ...init } = message.fields;
        return !dispatchTrustedEvent(target, new WheelEvent("wheel", {
          ...init, ...notches(message.fields, this.os), clientX: x, clientY: y, screenX: message.fields.screenX ?? x, screenY: message.fields.screenY ?? y, bubbles: true, composed: true, cancelable: message.cancelable,
          view: this.document.defaultView,
        }), time);
      }
      case "keydown": case "keyup":
        return this.keyboard(message.type, message.fields, time);
      case "ime":
        if (popupIn(this.document)?.content.list?.takesAll ?? popupIn(this.document) !== undefined) return true;
        return inputComposition(this.document, message.target, message.fields.kind, message.fields.text, message.fields.selection, time);
      case "drop": {
        const hit = pointedAt(this.document, message.target, message.fields);
        const target = implementsNode(hit, Element) ? hit : hit?.parentElement ?? null;
        const { kind, x, y, altKey, ctrlKey, metaKey, shiftKey, mimes, files } = message.fields;
        const init: MouseInit = {
          clientX: x, clientY: y, screenX: message.fields.screenX ?? x, screenY: message.fields.screenY ?? y, buttons: 0,
          altKey, ctrlKey, metaKey, shiftKey, view: this.document.defaultView,
        };
        if (kind === "hover") {
          return this.drag.externalHover(target, mimes ?? [], init, time);
        }
        if (kind === "enter") {
          return this.drag.externalEnter(target, mimes ?? [], init, time);
        }
        if (kind === "over") {
          return this.drag.externalOver(target, mimes ?? [], init, time);
        }
        if (kind === "leave") {
          return this.drag.externalLeave(init, time);
        }
        return this.drag.externalDrop(target, files ?? [], init, time);
      }
    }
  }

  keyboard(type: "keydown" | "keyup", fields: KeyFields, time: number): boolean {
    // Escape ends a drag before anything else sees the key, as in Chromium.
    if (type === "keydown" && fields.key === "Escape" && this.drag.cancel()) return true;
    // The release of a key that went to suggestions is not for the page either.
    const taken = type === "keyup" && this.#taken !== null && this.#taken === fields.code;
    this.#taken = null;
    if (taken) return true;
    const popup = popupIn(this.document);
    if (popup !== undefined) {
      const { key, list } = popup.content;
      const passes = type === "keydown" && !fields.metaKey && (list !== undefined || !fields.ctrlKey && !fields.altKey) ? key(fields, time) === false : list?.takesAll === false;
      if (!passes) {
        if (type === "keydown" && list?.takesAll === false) this.#taken = fields.code;
        return true;
      }
    }
    if (this.os === "windows" && fields.code === "AltRight") {
      this.#altGraph = type === "keydown" && fields.key === "AltGraph";
    }
    const target = focusedElement(this.document);
    const previousSpaceTarget = this.#spaceChain[0];
    if (type === "keyup" && fields.key === " ") this.setSpaceTarget(null);
    if (type === "keydown" && !fields.altKey && !fields.ctrlKey && !fields.metaKey &&
        !["Shift", "Control", "Alt", "Meta"].includes(fields.key)) noteKeyboardModality(this.document);
    const composing = fields.isComposing || isComposing(this.document);
    const keyCode = legacyKeyCode(fields, composing, this.os);
    const init = { ...fields, isComposing: composing, ...pointerEvents, keyCode };
    const event = new KeyboardEvent(type, init);
    if (!dispatchTrustedEvent(target ?? this.document, event, time)) return true;
    if (type === "keydown" && fields.key === "Escape" && !composing && dismissModal(this.document, time)) return true;
    const shortcut = fields.altKey || fields.ctrlKey || fields.metaKey;
    // Winit's logical character includes Option on macOS. Its Windows
    // backend filters out AltGr's synthetic Ctrl and Alt for hardware events.
    const textModifier = fields.altKey && !fields.metaKey &&
      (this.os === "macos" && !fields.ctrlKey || this.os === "windows" && this.#altGraph && fields.ctrlKey);
    const text = !composing && (!shortcut || textModifier) && /^[^\p{Cc}]$/u.test(fields.key) ? fields.key : null;
    if (type === "keydown" && fields.text !== undefined && !composing && (!shortcut || textModifier)) {
      let changed = false;
      for (const char of fields.text) changed = this.typed(char, init, time) || changed;
      return changed;
    }
    // Enter follows a focused link at once, before any keypress.
    const follows = target !== null && /^(a|area)$/.test(target.localName) && target.hasAttribute("href") && !isEditable(target);
    const charCode = fields.key === "Enter" && !composing && !shortcut ? follows ? 0 : 13 : text?.codePointAt(0) ?? 0;
    if (type === "keydown" && charCode !== 0 &&
        !dispatchTrustedEvent(target ?? this.document, new KeyboardEvent("keypress", { ...init, keyCode: charCode, charCode }), time)) return true;
    if (fields.key === " " && spaceActivates(target)) {
      if (type === "keydown" && !composing && !fields.altKey && !fields.ctrlKey && !fields.metaKey &&
          target === focusedElement(this.document) && target.isConnected && !disabledControl(target)) {
        this.setSpaceTarget(target);
      }
      if (type === "keyup" && target !== previousSpaceTarget) return false;
    }
    if (target?.isConnected && this.document.defaultView && target === focusedElement(this.document, false) && editingHostFor(target) === target) {
      const os = this.os === "macos" || this.os === "windows" ? this.os : "linux";
      const move = movementKeybinding(os, "host", event);
      if (move) {
        const moves = selectionMoves(this.document);
        const moved = moveDocumentSelection(this.document, move.alter, move.direction, move.granularity, true);
        if (selectionMoves(this.document) !== moves || endsTyping(move.granularity)) closeStep(target);
        if (moved) return true;
      }
      const edited = editingKey(target, os, event, text, time);
      if (edited !== null) return edited;
    }
    // Shift goes on with a selection of the page's own text.
    if (type === "keydown" && fields.shiftKey && !editingHostFor(target ?? this.document.documentElement!) && !documentSelection(this.document).isCollapsed &&
        !(target !== null && /^(input|textarea|select)$/.test(target.localName))) {
      const os = this.os === "macos" || this.os === "windows" ? this.os : "linux";
      const move = movementKeybinding(os, "host", event);
      if (move && moveDocumentSelection(this.document, move.alter, move.direction, move.granularity, false)) return true;
    }
    if (target === null) return false;
    const changed = keyboardDefault(this.document, target, event, time, text);
    return changed || target.isConnected && scrollByKey(target, this.#pressed, event);
  }

  /** One character of a press that gave several. The first can move the focus. */
  typed(char: string, init: KeyboardInit, time: number): boolean {
    const target = focusedElement(this.document);
    const keyCode = char.codePointAt(0)!;
    if (!dispatchTrustedEvent(target ?? this.document, new KeyboardEvent("keypress", { ...init, key: char, keyCode, charCode: keyCode }), time)) return true;
    if (target === null) return false;
    const key = new KeyboardEvent("keydown", { ...init, key: char });
    const host = target.isConnected && this.document.defaultView !== null && target === focusedElement(this.document, false) && editingHostFor(target) === target;
    const os = this.os === "macos" || this.os === "windows" ? this.os : "linux";
    return (host ? editingKey(target, os, key, char, time) : null) ?? keyboardDefault(this.document, target, key, time, char);
  }

  /** Keeps what a pointer holds right while a list takes its presses and releases. */
  heldInList(pointer: Pointer, type: string, fields: PointerFields, owner: HTMLElement | null): void {
    pointer.buttons = fields.buttons;
    if (type === "pointermove") return;
    pointer.clickPress = pointer.selection = pointer.scrolls = null;
    this.active(pointer, null);
    this.drag.disarm();
    // The page gets the release of a press that closed the list. As in Chromium its click goes to what is around both.
    pointer.down = type === "pointerdown" && popupIn(this.document) === undefined ? owner : null;
  }

  setSpaceTarget(target: Element | null): void {
    const previous = this.chain("active");
    this.#spaceChain = elementChain(target);
    changeStateChain(previous, this.chain("active"), ElementState.Active);
  }
}

/** Between whole pixels, as Chromium counts it. */
function movementFrom(from: { x: number; y: number }, to: { x: number; y: number }) {
  return { movementX: Math.floor(to.x) - Math.floor(from.x), movementY: Math.floor(to.y) - Math.floor(from.y) };
}

// The host reports no window position, so screen coordinates equal client
// coordinates, as Chromium reports them on Wayland.
function mouseInit(fields: PointerFields, document: Document) {
  return {
    pointerId: fields.pointerId, pointerType: fields.pointerType, isPrimary: fields.isPrimary,
    clientX: fields.x, clientY: fields.y, screenX: fields.screenX ?? fields.x, screenY: fields.screenY ?? fields.y, pressure: fields.pressure, buttons: fields.buttons,
    altKey: fields.altKey, ctrlKey: fields.ctrlKey, metaKey: fields.metaKey, shiftKey: fields.shiftKey,
    view: document.defaultView,
  } satisfies MouseInit & { pointerId: number; pointerType: string; isPrimary: boolean; pressure: number };
}

// keyCode follows Chromium: the Windows virtual-key code for a key value
// that is not printable (ui/events/keycodes/keyboard_code_conversion.cc),
// otherwise the letter or digit typed, otherwise the US-layout code of the
// physical key, and numpad keys always by their position.
const keyCodes: Record<string, number> = {
  Backspace: 8, Tab: 9, Clear: 12, Enter: 13, Shift: 16, Control: 17, Alt: 18, Pause: 19, CapsLock: 20,
  KanaMode: 21, HangulMode: 21, JunjaMode: 23, FinalMode: 24, HanjaMode: 25, KanjiMode: 25, Escape: 27,
  Convert: 28, NonConvert: 29, Accept: 30, ModeChange: 31, " ": 32, PageUp: 33, PageDown: 34, End: 35, Home: 36,
  ArrowLeft: 37, ArrowUp: 38, ArrowRight: 39, ArrowDown: 40, Select: 41, Print: 42, Execute: 43, PrintScreen: 44,
  Insert: 45, Delete: 46, Help: 47, Meta: 91, ContextMenu: 93, Standby: 95, NumLock: 144, ScrollLock: 145,
  BrowserBack: 166, BrowserForward: 167, BrowserRefresh: 168, BrowserStop: 169, BrowserSearch: 170,
  BrowserFavorites: 171, BrowserHome: 172, AudioVolumeMute: 173, AudioVolumeDown: 174, AudioVolumeUp: 175,
  MediaTrackNext: 176, MediaTrackPrevious: 177, MediaStop: 178, MediaPlayPause: 179, LaunchMail: 180,
  LaunchMediaPlayer: 181, LaunchApplication1: 182, LaunchApplication2: 183, AltGraph: 225, Process: 229,
  Attn: 246, CrSel: 247, ExSel: 248, EraseEof: 249, Play: 250, ZoomToggle: 251,
};
const numpadCodes: Record<string, number> = {
  NumpadMultiply: 106, NumpadAdd: 107, NumpadSubtract: 109, NumpadDecimal: 110, NumpadDivide: 111,
};
const punctuationCodes: Record<string, number> = {
  Space: 32, Semicolon: 186, Equal: 187, Comma: 188, Minus: 189, Period: 190, Slash: 191, Backquote: 192,
  BracketLeft: 219, Backslash: 220, BracketRight: 221, Quote: 222, IntlBackslash: 226,
};

function legacyKeyCode({ key, code }: KeyFields, composing: boolean, os: string | undefined): number {
  if (composing) return 229;
  if (key === "Meta" && code === "MetaRight") {
    if (os === "macos") return 93;
    if (os === "windows") return 92;
  }
  if (Object.hasOwn(keyCodes, key)) return keyCodes[key];
  const functionKey = /^F([1-9]|1[0-9]|2[0-4])$/.exec(key);
  if (functionKey !== null) return 111 + Number(functionKey[1]);
  const numpad = /^Numpad([0-9])$/.exec(code);
  if (numpad !== null && [...key].length === 1) return 96 + Number(numpad[1]);
  if (Object.hasOwn(numpadCodes, code)) return numpadCodes[code];
  if (/^[A-Za-z0-9]$/.test(key)) return key.toUpperCase().charCodeAt(0);
  if (/^(Key[A-Z]|Digit[0-9])$/.test(code)) return code.charCodeAt(code.length - 1);
  return Object.hasOwn(punctuationCodes, code) ? punctuationCodes[code] : 0;
}

function setPointerCapture(this: Element, pointerId: number): void {
  const pointer = controllers.get(this.ownerDocument)?.pointers.get(pointerId | 0);
  if (pointer === undefined) throw new DOMException("Unknown pointer ID", "NotFoundError");
  if (!this.isConnected) throw new DOMException("The element is detached", "InvalidStateError");
  if (pointer.buttons !== 0 && !pointer.scrollbar) pointer.pendingCapture = this;
}

function releasePointerCapture(this: Element, pointerId: number): void {
  const pointer = controllers.get(this.ownerDocument)?.pointers.get(pointerId | 0);
  if (pointer === undefined) throw new DOMException("Unknown pointer ID", "NotFoundError");
  if (pointer.pendingCapture === this) pointer.pendingCapture = null;
}

function hasPointerCapture(this: Element, pointerId: number): boolean {
  return controllers.get(this.ownerDocument)?.pointers.get(pointerId | 0)?.pendingCapture === this;
}

// HTML's activation-triggering input events: keydown, a mouse or pen press, and
// the end of a touch. The pinned Chromium grants activation to every trusted
// keydown it receives through DevTools input, Escape included.
function activates(message: InputMessage): boolean {
  switch (message.type) {
    case "keydown": return true;
    case "pointerdown": return message.fields.pointerType !== "touch";
    case "pointerup": return message.fields.pointerType === "touch";
    case "drop": return message.fields.kind === "drop";
    default: return false;
  }
}

export function installInput(document: Document, host: {
  os?: string;
  inputResult(id: number, defaultPrevented: boolean): void;
  /** A press left the focus where the user can type. */
  pressedIntoText?(): void;
  postTask?(callback: () => void): void;
  /** Runs the realm's microtasks; each listener of host input is followed by one. */
  microtaskCheckpoint?(): void;
  dragImage?(nodeId: number, x: number, y: number, pointerX: number, pointerY: number): void;
  dragImageMove?(pointerX: number, pointerY: number): void;
}) {
  const postTask = host.postTask?.bind(host) ?? ((callback: () => void) => void Promise.resolve().then(callback));
  const ownDragImage = host.dragImage?.bind(host);
  if (ownDragImage !== undefined) dragImageHosts.set(document, ownDragImage);
  const dragImage = ownDragImage === undefined
    ? undefined
    : (element: Element | null, x: number, y: number, pointerX = 0, pointerY = 0) => {
        if (element === null) {
          ownDragImage(0, 0, 0, 0, 0);
          return;
        }
        const owner = element.ownerDocument ?? document;
        const targetHost = owner === document ? ownDragImage : dragImageHosts.get(owner);
        if (targetHost === undefined) {
          ownDragImage(0, 0, 0, 0, 0);
          return;
        }
        if (documentJournal(owner)?.hasSink) flushDocument(owner);
        try {
          targetHost(nodeId(element), x, y, pointerX, pointerY);
        } catch {
          ownDragImage(0, 0, 0, 0, 0);
          return;
        }
        if (owner !== document) host.dragImageMove?.(pointerX, pointerY);
      };
  const dragImageMove = host.dragImageMove?.bind(host);
  const controller = new InputController(document, host.os, { postTask, os: host.os, dragImage, dragImageMove });
  controllers.set(document, controller);
  for (const [name, value] of Object.entries({ setPointerCapture, releasePointerCapture, hasPointerCapture })) {
    Object.defineProperty(Element.prototype, name, { value, configurable: true, writable: true });
  }
  const checkpoint = host.microtaskCheckpoint?.bind(host);
  if (checkpoint !== undefined) setTaskCheckpoint(checkpoint);
  const dispatch = (message: InputMessage): void => {
    const prevented = checkpoint === undefined
      ? controller.dispatch(message)
      : runNativeTask(checkpoint, () => controller.dispatch(message));
    if (message.type === "pointerdown" && host.pressedIntoText !== undefined) {
      const focused = focusedElement(document, false);
      if (focused !== null && (textControl(focused) || isEditingHost(focused))) host.pressedIntoText();
    }
    host.inputResult(message.id, prevented);
  };
  return Object.assign(dispatch, {
    checkpoint,
    /** Whether the pointer stays with this document over others. The drag of a selection does too. */
    capturesPointer: (id: number) => {
      const pointer = controller.pointers.get(id);
      return pointer !== undefined && (pointer.pendingCapture?.isConnected === true || (pointer.selection ?? pointer.listBox) !== null);
    },
  });
}
