// SPDX-License-Identifier: MIT
// apps/lib-prosemirror: a stock ProseMirror editor with lists, marks and an
// inline atom. The script types, splits, joins and marks text, undoes and
// redoes, selects by key and mouse, drags, pastes markup, composes IME text,
// edits emoji, marks and text in both directions, and edits a long note.
// Every checkpoint carries the editor's document and selection next to the
// DOM it rendered.

import assert from "node:assert/strict";
import { createRecorder, waitFor } from "../scripts/library-helpers.mjs";

const text = (value, ...marks) => ({ type: "text", text: value, ...(marks.length ? { marks: marks.map((type) => ({ type })) } : {}) });
const mention = { type: "mention", attrs: { name: "ada" } };
const p = (...content) => ({ type: "paragraph", ...(content.length ? { content } : {}) });
const item = (...content) => ({ type: "list_item", content });
const list = (...content) => ({ type: "bullet_list", content });
const doc = (...content) => ({ type: "doc", content });

/** ProseMirror closes a composition a moment after its last event. */
const settled = (driver) => waitFor(driver, "!editor.view.composing && editor.view.input.compositionNodes.length === 0");

/**
 * ProseMirror tells Chrome by its user agent. There it puts an image after a
 * last atom, and reports the end of composed text for any caret inside it.
 */
function snapshot(driver) {
  return driver.eval(`(() => {
    const { state, dom, composing } = editor.view;
    const { $anchor, anchor, head, empty } = state.selection;
    return {
      doc: state.doc.toJSON(),
      selection: composing ? null : [anchor, head],
      html: dom.innerHTML.replaceAll('<img class="ProseMirror-separator" alt="">', ""),
      focused: document.activeElement === dom,
      marks: (state.storedMarks ?? (empty ? $anchor.marks() : [])).map((mark) => mark.type.name),
    };
  })()`);
}

async function runProseMirrorScript(driver, { screenshotDir = null } = {}) {
  const { record, snap, checkpoints, screenshots } = createRecorder(driver, { screenshotDir, snapshot, settle: true });
  const keys = async (...names) => {
    for (const name of names) {
      const parts = name.split("+");
      const key = parts.pop();
      await driver.press(key, Object.fromEntries(parts.map((part) => [part.toLowerCase(), true])));
      // ProseMirror takes a new caret from selectionchange, which follows the key.
      await driver.waitForIdle(1);
    }
  };
  /** Start from a document with the caret at `anchor`, or a selection to `head`. */
  const load = async (content, anchor, head = anchor) => {
    await driver.eval(`(() => {
      const { view } = editor;
      editor.load(${JSON.stringify(content)});
      const Selection = view.state.selection.constructor;
      view.focus();
      view.dispatch(view.state.tr.setSelection(Selection.create(view.state.doc, ${anchor}, ${head})));
    })()`);
    await driver.waitForIdle();
  };
  const check = async (name, content, selection) => {
    await driver.waitForIdle();
    const state = await record(name);
    assert.deepEqual(state.doc, content, name);
    if (selection !== undefined) assert.deepEqual(state.selection, selection, `${name} selection`);
    return state;
  };

  await driver.waitForSelector(".ProseMirror");
  await driver.waitForIdle();

  await driver.click(".ProseMirror");
  await driver.type("Hello wrld");
  await check("typed", doc(p(text("Hello wrld"))), [11, 11]);
  await keys("ArrowLeft", "ArrowLeft", "ArrowLeft");
  await driver.type("o");
  await check("typed-inside", doc(p(text("Hello world"))), [9, 9]);
  await keys("End", "Backspace", "Home", "Delete");
  await check("deleted", doc(p(text("ello worl"))), [1, 1]);
  await keys("End", "primary+Backspace");
  await check("word-deleted", doc(p(text("ello "))), [6, 6]);

  await load(doc(p(text("onetwo"))), 4);
  await keys("Enter");
  await driver.type("x");
  await check("split", doc(p(text("one")), p(text("xtwo"))), [7, 7]);
  await keys("ArrowLeft", "Delete", "Backspace");
  await check("joined", doc(p(text("onetwo"))), [4, 4]);
  await keys("Shift+Enter");
  await driver.type("y");
  await check("line-break", doc(p(text("one"), { type: "hard_break" }, text("ytwo"))), [6, 6]);

  // Typed text takes the stored mark, and a mark toggles off again.
  await load(doc(p(text("ab"))), 3);
  await keys("primary+b");
  await driver.type("cd");
  await keys("primary+b");
  await driver.type("ef");
  await check("marks", doc(p(text("ab"), text("cd", "strong"), text("ef"))), [7, 7]);
  await keys("Shift+ArrowLeft", "Shift+ArrowLeft", "primary+i");
  await check("marked-selection", doc(p(text("ab"), text("cd", "strong"), text("ef", "em"))), [7, 5]);
  await driver.type("g");
  await check("typed-over-mark", doc(p(text("ab"), text("cd", "strong"), text("g", "em"))), [6, 6]);
  await keys("primary+z", "primary+z");
  await check("undone", doc(p(text("ab"), text("cd", "strong"), text("ef"))));
  await keys("primary+y", "primary+y");
  await check("redone", doc(p(text("ab"), text("cd", "strong"), text("g", "em"))));

  // The atom is one step for the arrows, in or out of a selection.
  await load(doc(p(text("a"), mention, text("b"))), 2);
  await keys("ArrowRight");
  const onAtom = await record("arrow-onto-atom");
  assert.deepEqual(onAtom.selection, [2, 3]);
  await keys("ArrowRight");
  await driver.type("x");
  await check("typed-after-atom", doc(p(text("a"), mention, text("xb"))), [4, 4]);
  await keys("ArrowLeft", "ArrowLeft", "ArrowLeft");
  await driver.type("y");
  await check("typed-before-atom", doc(p(text("ay"), mention, text("xb"))), [3, 3]);
  await keys("Shift+ArrowRight", "Shift+ArrowRight");
  await check("selected-across-atom", doc(p(text("ay"), mention, text("xb"))), [3, 5]);
  await keys("Backspace");
  await check("deleted-across-atom", doc(p(text("ayb"))), [3, 3]);
  await load(doc(p(mention)), 2);
  await driver.type("z");
  await check("typed-after-last-atom", doc(p(mention, text("z"))), [3, 3]);
  await load(doc(p(mention, mention)), 2);
  await driver.type("z");
  await check("typed-between-atoms", doc(p(mention, text("z"), mention)), [3, 3]);

  await load(doc(list(item(p(text("one")), list(item(p(text("in")))))), p(text("end"))), 12);
  await keys("Enter");
  await driver.type("new");
  await check("nested-item", doc(list(item(p(text("one")), list(item(p(text("in"))), item(p(text("new")))))), p(text("end"))), [19, 19]);
  await keys("Shift+Tab");
  await check("lifted-item", doc(list(item(p(text("one")), list(item(p(text("in"))))), item(p(text("new")))), p(text("end"))), [21, 21]);
  await keys("Tab", "Home", "Backspace");
  await record("joined-item");
  await snap("prosemirror-list");

  // Press in one word and release in another.
  await load(doc(p(text("select with the mouse"))), 1);
  const points = await driver.eval(`[editor.view.coordsAtPos(8), editor.view.coordsAtPos(12)].map(({ left, top, bottom }) => ({ x: left, y: (top + bottom) / 2 }))`);
  await driver.drag(points[0], points[1]);
  await check("mouse-selection", doc(p(text("select with the mouse"))), [8, 12]);
  await driver.type("by");
  await check("typed-over-mouse-selection", doc(p(text("select by the mouse"))), [10, 10]);

  // Drag the selected word into the next paragraph.
  await load(doc(p(text("move this word")), p(text("to there"))), 6, 11);
  const [from, to] = await driver.eval(`[editor.view.coordsAtPos(8), editor.view.coordsAtPos(20)].map(({ left, top, bottom }) => ({ x: left, y: (top + bottom) / 2 }))`);
  await driver.drag(from, to);
  await check("dragged-word", doc(p(text("move word")), p(text("to this there"))), [15, 20]);

  await load(doc(p(text("ab"))), 2);
  await driver.eval(`(async () => {
    const data = { "text/plain": "x", "text/html": "<p>one <b>two</b></p><ul><li>three</li></ul>" };
    await navigator.clipboard.write([new ClipboardItem(Object.fromEntries(
      Object.entries(data).map(([type, value]) => [type, new Blob([value], { type })])))]);
    window.written = true;
  })(); undefined`);
  await waitFor(driver, "window.written");
  await keys("primary+v");
  await waitFor(driver, `editor.view.state.doc.textContent.includes("three")`);
  await record("pasted");

  // Composition: text in a mark, at an atom, canceled, and over a selection.
  await load(doc(p(text("a"), text("b", "strong"), text("c"))), 3);
  await driver.compose("に");
  await driver.compose("にほ", 1);
  await check("composing", doc(p(text("a"), text("bにほ", "strong"), text("c"))));
  await driver.commit("日本");
  await settled(driver);
  await check("composed", doc(p(text("a"), text("b日本", "strong"), text("c"))), [5, 5]);
  await load(doc(p(text("ab"))), 2);
  await driver.compose("か");
  await driver.compose("");
  await settled(driver);
  await check("composition-canceled", doc(p(text("ab"))), [2, 2]);
  await load(doc(p(text("a"), mention, text("b"))), 3);
  await driver.compose("か");
  await driver.commit("火");
  await settled(driver);
  await check("composed-after-atom", doc(p(text("a"), mention, text("火b"))), [4, 4]);
  await load(doc(p()), 1);
  await driver.compose("n");
  await driver.compose("ni");
  await driver.commit("に");
  await settled(driver);
  await check("composed-in-empty-line", doc(p(text("に"))), [2, 2]);
  await load(doc(p(text("abcd"))), 2, 4);
  await driver.compose("か");
  await driver.commit("か");
  await settled(driver);
  await check("composed-over-selection", doc(p(text("aかd"))), [3, 3]);
  await keys("primary+z");
  await check("composition-undone", doc(p(text("abcd"))));

  // Clusters, and text in both directions.
  const family = "\u{1f468}\u200d\u{1f469}\u200d\u{1f467}";
  await load(doc(p(text("a"))), 2);
  await driver.type("blåbær");
  await driver.commit(family);
  await check("norwegian-and-emoji", doc(p(text(`ablåbær${family}`))), [16, 16]);
  await keys("ArrowLeft");
  await check("cluster-step", doc(p(text(`ablåbær${family}`))), [8, 8]);
  await keys("ArrowRight", "Backspace");
  await check("cluster-deleted", doc(p(text("ablåbær"))), [8, 8]);
  await load(doc(p(text("cafe\u0301"))), 6);
  await keys("Backspace");
  await check("mark-deleted", doc(p(text("cafe"))), [5, 5]);
  await load(doc(p(text("ab \u0633\u0644\u0627\u0645 cd"))), 1);
  const steps = [];
  for (let step = 0; step < 10; step++) {
    await keys("ArrowRight");
    steps.push((await snapshot(driver)).selection[1]);
  }
  checkpoints.push({ name: "bidi-steps", state: steps });
  await driver.type("x");
  await record("typed-in-bidi");

  // A long note, whose paragraphs Vellium lays out in groups of about 32.
  // Type, split, join and select across many lines, and find positions on
  // lines spread across the note again from their coordinates.
  const lines = Array.from({ length: 300 }, (_, i) => p(text(`Line ${String(i).padStart(3, "0")} of the note.`)));
  const at = (line, offset = 0) => 1 + 23 * line + offset;
  const reveal = async (pos) => {
    await driver.eval(`(() => {
      const { view } = editor;
      const { node } = view.domAtPos(${pos});
      (node.nodeType === 1 ? node : node.parentElement).scrollIntoView({ block: "center" });
    })()`);
    await driver.waitForIdle();
  };
  await load(doc(...lines), at(150, 4));
  await reveal(at(150));
  await driver.type("s");
  const typedLines = [...lines];
  typedLines[150] = p(text("Lines 150 of the note."));
  await check("long-typed", doc(...typedLines), [at(150, 5), at(150, 5)]);
  await keys("Enter");
  const splitLines = [...lines];
  splitLines.splice(150, 1, p(text("Lines")), p(text(" 150 of the note.")));
  await check("long-split", doc(...splitLines), [at(150, 7), at(150, 7)]);
  await keys("Backspace");
  await check("long-joined", doc(...typedLines), [at(150, 5), at(150, 5)]);
  await keys(...Array(40).fill("Shift+ArrowDown"));
  await record("long-selected-by-key");
  await load(doc(...lines), at(155, 2));
  await reveal(at(160));
  const [start, end] = await driver.eval(`[editor.view.coordsAtPos(${at(155, 2)}), editor.view.coordsAtPos(${at(165, 6)})].map(({ left, top, bottom }) => ({ x: left, y: (top + bottom) / 2 }))`);
  await driver.drag(start, end);
  await check("long-mouse-selection", doc(...lines), [at(155, 2), at(165, 6)]);
  await driver.type("z");
  const draggedLines = [...lines];
  draggedLines.splice(155, 11, p(text("Liz65 of the note.")));
  await check("long-typed-over-selection", doc(...draggedLines), [at(155, 3), at(155, 3)]);
  await load(doc(...lines), 1);
  const edges = [];
  for (const line of [0, 31, 32, 127, 128, 159, 160, 161, 298, 299]) {
    await reveal(at(line));
    edges.push(await driver.eval(`(() => {
      const { view } = editor;
      const pos = ${at(line, 3)};
      const here = view.coordsAtPos(pos);
      const next = ${line} < 299 ? view.coordsAtPos(pos + 23) : null;
      const found = view.posAtCoords({ left: here.left + 1, top: (here.top + here.bottom) / 2 });
      return { line: ${line}, found: found?.pos === pos, step: next && next.top - here.top };
    })()`));
  }
  checkpoints.push({ name: "long-positions", state: edges });
  assert.ok(edges.every((edge) => edge.found && (edge.step === null || edge.step === 32)), JSON.stringify(edges));

  await load(doc({ type: "heading", content: [text("Title")] }, p(text("Some "), text("strong", "strong"), text(" and "), text("slanted", "em"), text(" text for "), mention), list(item(p(text("one")))), p()), 1);
  await snap("prosemirror-document");

  return { checkpoints, screenshots };
}

export default {
  name: "lib-prosemirror",
  dir: "apps/lib-prosemirror",
  libraries: ["prosemirror-view", "prosemirror-state", "prosemirror-model", "prosemirror-history", "prosemirror-keymap", "prosemirror-commands", "prosemirror-schema-list"],
  script: runProseMirrorScript,
};
