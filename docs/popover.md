# Popovers and the top layer

Vellium 0.6 implements the HTML Popover API: the `popover` attribute, the
`showPopover()`, `hidePopover()` and `togglePopover()` methods, `:popover-open`,
the `beforetoggle` and `toggle` events, light dismiss, and invoker buttons. An
app that uses them, React DevTools' "Highlight updates when components render"
among them, runs as it does in a browser. This page says what is covered, what
is not, and how it was checked.

## What works

- **The attribute.** `popover` is `auto`, `hint` or `manual`; an empty value is
  `auto`, and any other value is `manual`. `element.popover` reflects it. Setting
  or removing the attribute while the popover is showing hides it first.
- **The methods.** `showPopover({ source })`, `hidePopover()` and
  `togglePopover({ force, source })` throw the same exceptions as a browser: a
  `NotSupportedError` for an element that is not a popover, an
  `InvalidStateError` for a disconnected one, and a `TypeError` for a `source`
  that is not an element (`null` included).
- **State and rendering.** `:popover-open` matches a showing popover. A closed
  popover has no box; a showing one is a fixed box centered in the viewport, as
  the HTML rendering section has it, and an author's own `position`, `inset` and
  `margin` win over that default.
- **Anchors.** The element that opened a popover, through `popovertarget` or as
  the `source` of `showPopover()`, is its anchor without a name, for
  `position-area` and `anchor()`.
- **Events.** `beforetoggle` (cancelable when opening) and `toggle` fire as
  `ToggleEvent`, with `oldState`, `newState` and `source`. A toggle event is
  queued once however many times the popover changes in a task.
- **Light dismiss.** A press and release outside an `auto` or `hint` popover,
  and Escape, close it, along with what was opened from it. It runs between
  `mouseup` and `click`, as in browsers. Popovers nest through the tree, through
  the element that invoked them, and through a dialog opened inside them.
- **Invokers.** `popovertarget` and `popovertargetaction` on a `button` or an
  `input` of type button, image, reset or submit that does not submit a form,
  and the `popoverTargetElement` and `popoverTargetAction` properties. A
  control in a disabled fieldset does not invoke.
- **Fading in and out.** `@starting-style` gives what a popover or dialog
  transitions from when it opens. With `transition-behavior: allow-discrete`,
  transitions of `display` and `overlay` keep it rendered and in the top layer
  until they end. A closed modal dialog keeps its place in the meantime.
- **Focus.** `autofocus` inside a popover takes focus when it opens. Hiding a
  popover returns focus to where it was when focus was inside.
- **The top layer.** Showing popovers and modal dialogs share one top layer,
  ordered by when each joined: a popover shown over a modal is above it. Paint
  and hit testing follow that order, above any `z-index`.
- **Backdrops.** `::backdrop` of modal dialogs and showing popovers, below its
  element in the top layer, with the styles and clicks of Chromium's. The
  viewport contains it and the element, also inside of transformed boxes.
- **Dialogs.** Opening a dialog with `show()` or `showModal()` closes the `auto`
  and `hint` popovers it is not inside; `manual` ones stay. A dialog that is
  showing as a popover cannot also open as a modal, and a modal dialog cannot be
  shown as a popover.
- **`document.elementsFromPoint(x, y)`**, which light dismiss and DevTools'
  inspector both need.

The runtime checks this against Chromium: a comparison harness
(`tests/compat/src/popover.test.mjs`) runs the same page in both and requires
the logs to match line for line (top layer stacking, events, invokers, dialogs,
and the DevTools highlight canvas), and the native WPT lane runs the
web-platform-tests popover pages (below).

## Known gaps

These are not implemented, and each has an entry in
[`tests/wpt/ui/expected-failures.json`](../tests/wpt/ui/expected-failures.json):

- **The `command` and `commandfor` invokers** and the `CommandEvent`.
- **The `interestfor` invokers** and their interest events.
- **Declarative shadow DOM** (`<template shadowrootmode>`), so the WPT pages that
  build their shadow trees that way cannot run.
- **Element fullscreen.** `requestFullscreen()` works for the document element
  only, so fullscreen elements are not in the top layer.
- **The page behind a modal dialog is not inert** (hit testing and focus). Its
  backdrop takes the clicks as long as it covers the page, but the keyboard
  still gets to the page, and `elementsFromPoint` lists what is behind the
  dialog.
- **Transitions and animations of `::backdrop`.** It takes its final style at
  once. A backdrop of an element with `display: table`, or of a form control or
  image that is a popover, is not drawn.
- **Inertness on the way out.** In Chromium nothing in an element that fades
  out can be clicked or focused. Here it can until it is gone.
- **Touch input** for light dismiss and invokers; the test control has no touch
  pointer.
- **`HTMLFieldSetElement`**, so `fieldset.disabled = true` is a plain property.
  A fieldset disabled by its attribute stops its invokers.

## Web platform tests

The native lane runs 79 pages from `html/semantics/popovers/` at the pinned
revision, the ones Chromium itself passes. 3,749 of their 3,842 subtests pass, and
37 of the 79 pages pass completely. The remaining subtests are listed with the
reason, either one of the missing features above or an open failure with its
symptom. Run them with:

```
VELLIUM_GPU_TESTS=1 node tests/wpt/ui/run.mjs --engine native --subset popover
```

## Checking it by hand

With an app run under `vellium dev`, in the console:

```js
const p = document.createElement("div");
p.popover = "manual";
p.textContent = "hello";
document.body.append(p);
p.showPopover();
p.matches(":popover-open"); // true, and the box is centered above everything
```

For React DevTools, turn on "Highlight updates when components render" and
interact with the app: the canvas that draws the rectangles is a
`popover="manual"` element, so it stays above positioned content.
