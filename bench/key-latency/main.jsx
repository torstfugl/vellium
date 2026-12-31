// SPDX-License-Identifier: MIT
// A note editor made the way Tiptap apps are: ProseMirror with node views, some
// of them rendered by React through portals, decorations for the placeholder and
// the focused block, a selection toolbar, and React around it that reads the
// state after each transaction.
import "prosemirror-view/style/prosemirror.css";
import "./styles.css";
import { baseKeymap, chainCommands, exitCode, toggleMark } from "prosemirror-commands";
import { history, redo, undo } from "prosemirror-history";
import { keymap } from "prosemirror-keymap";
import { splitListItem } from "prosemirror-schema-list";
import { EditorState, Plugin, TextSelection } from "prosemirror-state";
import { Decoration, DecorationSet, EditorView } from "prosemirror-view";
import { memo, useEffect, useRef, useSyncExternalStore } from "react";
import { createPortal, flushSync } from "react-dom";
import { createRoot } from "react-dom/client";
import { note, schema } from "./schema.js";

const { nodes, marks } = schema;
const count = Number(new URLSearchParams(location.search).get("blocks") ?? globalThis.BLOCKS ?? 500);

/** The state of the editor for React, and the portals of its node views. */
const store = {
  view: null, version: 0, portals: new Map(), portalList: [], listeners: new Set(),
  subscribe: listener => { store.listeners.add(listener); return () => store.listeners.delete(listener); },
  changed() { store.version++; for (const listener of store.listeners) listener(); },
  portal(key, element) {
    if (element === null) store.portals.delete(key); else store.portals.set(key, element);
    store.portalList = [...store.portals.values()];
    store.changed();
  },
};

const placeholder = new Plugin({
  props: {
    decorations({ doc, selection }) {
      const found = [];
      doc.descendants((node, pos) => {
        const here = selection.anchor >= pos && selection.anchor <= pos + node.nodeSize;
        if (here && node.isTextblock && node.content.size === 0) {
          found.push(Decoration.node(pos, pos + node.nodeSize, { class: "is-empty", "data-placeholder": "Write something" }));
        }
        return false;
      });
      return DecorationSet.create(doc, found);
    },
  },
});

const focus = new Plugin({
  props: {
    decorations({ doc, selection }) {
      const { $anchor } = selection;
      if ($anchor.depth === 0) return null;
      return DecorationSet.create(doc, [Decoration.node($anchor.before(1), $anchor.after(1), { class: "has-focus" })]);
    },
  },
});

const blockIds = new Plugin({
  appendTransaction(transactions, before, after) {
    if (!transactions.some(tr => tr.docChanged) || before.doc.childCount === after.doc.childCount) return null;
    const { $from } = after.selection;
    const node = $from.parent;
    const previous = $from.depth === 1 && $from.index(0) > 0 ? after.doc.child($from.index(0) - 1) : null;
    if (previous === null || node.attrs.id === undefined || node.attrs.id !== previous.attrs.id) return null;
    return after.tr.setNodeMarkup($from.before(), undefined, { ...node.attrs, id: "n" + store.version });
  },
});

/** The selection toolbar, placed over the selection as tiptap's BubbleMenu does. */
const bubble = new Plugin({
  view(view) {
    const menu = document.createElement("div");
    menu.className = "bubble";
    for (const name of ["strong", "em", "code"]) {
      const button = menu.appendChild(document.createElement("button"));
      button.textContent = name[0];
      button.onmousedown = event => { event.preventDefault(); toggleMark(marks[name])(view.state, view.dispatch); };
    }
    view.dom.parentElement.append(menu);
    const update = (now, before) => {
      if (before?.doc.eq(now.state.doc) && before.selection.eq(now.state.selection)) return;
      const { from, to, empty } = now.state.selection;
      if (empty || !now.hasFocus()) { menu.style.visibility = "hidden"; return; }
      const start = now.coordsAtPos(from), end = now.coordsAtPos(to);
      const box = menu.offsetParent.getBoundingClientRect(), own = menu.getBoundingClientRect();
      menu.style.left = `${Math.max(0, (start.left + end.left) / 2 - box.left - own.width / 2)}px`;
      menu.style.top = `${start.top - box.top + menu.offsetParent.scrollTop - own.height - 8}px`;
      menu.style.visibility = "visible";
    };
    return { update, destroy: () => menu.remove() };
  },
});

function taskView(node, view, getPos) {
  const dom = document.createElement("div");
  dom.className = "task";
  const label = dom.appendChild(document.createElement("label"));
  label.contentEditable = "false";
  const box = label.appendChild(document.createElement("input"));
  box.type = "checkbox";
  const contentDOM = dom.appendChild(document.createElement("div"));
  const show = next => { box.checked = next.attrs.done; dom.dataset.done = String(next.attrs.done); };
  box.onchange = () => view.dispatch(view.state.tr.setNodeMarkup(getPos(), undefined, { ...node.attrs, done: box.checked }));
  show(node);
  return { dom, contentDOM, update(next) { if (next.type !== node.type) return false; node = next; show(next); return true; } };
}

const CodeBlock = memo(function CodeBlock({ language }) {
  return <select value={language} onChange={() => {}} aria-label="Language">
    <option value="js">JavaScript</option><option value="cs">C#</option>
  </select>;
});

let nextKey = 0;
function codeView(node) {
  const key = "code" + nextKey++;
  const dom = document.createElement("div");
  dom.className = "codeblock";
  const header = dom.appendChild(document.createElement("div"));
  header.contentEditable = "false";
  const contentDOM = dom.appendChild(document.createElement("pre")).appendChild(document.createElement("code"));
  const render = () => store.portal(key, createPortal(<CodeBlock language={node.attrs.language} />, header, key));
  render();
  return {
    dom, contentDOM,
    update(next) { if (next.type !== node.type) return false; const same = next.attrs.language === node.attrs.language; node = next; if (!same) render(); return true; },
    ignoreMutation: mutation => mutation.type !== "selection" && !contentDOM.contains(mutation.target),
    destroy: () => store.portal(key, null),
  };
}

function active(state, name) {
  const { from, to, empty, $from } = state.selection;
  if (marks[name]) return empty ? !!marks[name].isInSet(state.storedMarks ?? $from.marks()) : state.doc.rangeHasMark(from, to, marks[name]);
  return $from.parent.type.name === name || $from.node(1)?.type.name === name;
}

const buttons = ["strong", "em", "code", "link", "heading", "bullet_list", "task", "code_block", "blockquote"];

function Toolbar() {
  const selected = useSyncExternalStore(store.subscribe, () => store.view === null ? "" : buttons.filter(name => active(store.view.state, name)).join());
  const on = selected.split(",");
  return <div className="toolbar">
    {buttons.map(name => <button key={name} className={on.includes(name) ? "on" : ""}>{name}</button>)}
    <span className="status">{count} blocks</span>
  </div>;
}

function Outline() {
  const headings = useSyncExternalStore(store.subscribe, () => {
    if (store.view === null) return "";
    const titles = [];
    store.view.state.doc.forEach(node => { if (node.type === nodes.heading) titles.push(node.textContent); });
    return titles.join("\n");
  });
  return <nav className="sidebar">{headings.split("\n").map((title, index) => <a key={index}>{title}</a>)}</nav>;
}

function Portals() {
  return useSyncExternalStore(store.subscribe, () => store.portalList);
}

function Editor() {
  const mount = useRef(null);
  useEffect(() => {
    const lineBreak = chainCommands(exitCode, () => false);
    const state = EditorState.create({
      doc: note(count),
      plugins: [history(), keymap({ "Mod-z": undo, "Mod-y": redo, "Mod-b": toggleMark(marks.strong), "Shift-Enter": lineBreak, Enter: splitListItem(nodes.list_item) }),
        keymap(baseKeymap), placeholder, focus, blockIds, bubble, ...globalThis.editorPlugins ?? []],
    });
    const view = new EditorView(mount.current, {
      state,
      nodeViews: { task: taskView, code_block: codeView },
      dispatchTransaction(tr) {
        view.updateState(view.state.apply(tr));
        store.changed();
      },
    });
    store.view = view;
    window.editor = {
      view, TextSelection,
      /** Puts the caret in the middle of the first paragraph from `index` on. */
      caret(index) {
        let place = 0;
        view.state.doc.forEach((node, offset, at) => { if (!place && at >= index && node.type === nodes.paragraph) place = offset + 1 + (node.content.size >> 1); });
        view.dispatch(view.state.tr.setSelection(TextSelection.create(view.state.doc, place)).scrollIntoView());
        view.focus();
      },
    };
    store.changed();
    return () => view.destroy();
  }, []);
  return <div className="scroller" ref={mount} />;
}

const root = createRoot(document.getElementById("root"));
flushSync(() => root.render(<div className="app"><Toolbar /><Outline /><Editor /><Portals /></div>));
