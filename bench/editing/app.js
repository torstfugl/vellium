// SPDX-License-Identifier: MIT
// What an app does around its editor: it measures the blocks in pieces once the
// note is open, checks the spelling of what changed and marks it, and saves the
// whole note two seconds after the first change.
import { DOMSerializer } from "prosemirror-model";
import { Plugin, PluginKey } from "prosemirror-state";
import { Decoration, DecorationSet } from "prosemirror-view";

const off = (globalThis.WITHOUT ?? "").split(",");
const work = globalThis.work = { measured: 0, checked: 0, saves: 0, notes: [] };

/** Runs in the page: how long a piece of the app's own work took. */
function timed(name, run) {
  const start = performance.now();
  const result = run();
  work.notes.push([name, start, performance.now() - start]);
  return result;
}

const spelling = new PluginKey("spelling");
/** Few words are unknown, as ProseMirror goes through all marked blocks for each block. */
const unknown = /\bpaper (?:light|page)\b/g;

const misspelled = new Plugin({
  key: spelling,
  state: {
    init: () => DecorationSet.empty,
    apply(tr, set) {
      set = set.map(tr.mapping, tr.doc);
      const found = tr.getMeta(spelling);
      if (found === undefined) return set;
      return set.remove(set.find(found.from, found.to)).add(tr.doc, found.marks);
    },
  },
  props: { decorations: state => spelling.getState(state) },
  view(view) {
    let timer = 0, next = 0;
    /** Reads the text of the blocks from `index` on out of the page, as extensions and spell checkers do. */
    function check(index, count) {
      const { doc } = view.state;
      let pos = 0;
      for (let at = 0; at < index; at++) pos += doc.child(at).nodeSize;
      const from = pos, marks = [];
      for (let at = index; at < Math.min(doc.childCount, index + count); at++) {
        const node = doc.child(at);
        const element = view.nodeDOM(pos);
        if (element.textContent.length > 0) {
          node.descendants((child, offset) => {
            if (child.isText) for (const match of child.text.matchAll(unknown)) {
              const start = pos + 1 + offset + match.index;
              marks.push(Decoration.inline(start, start + match[0].length, { class: "misspelled" }));
            }
          });
        }
        pos += node.nodeSize;
      }
      const old = spelling.getState(view.state).find(from, pos);
      if (old.length !== marks.length || old.some((mark, at) => mark.from !== marks[at].from || mark.to !== marks[at].to)) {
        view.dispatch(view.state.tr.setMeta(spelling, { from, to: pos, marks }).setMeta("addToHistory", false));
      }
    }
    // The whole note is checked in pieces after it was opened.
    const piece = () => {
      timed("spelling", () => check(next, 100));
      next += 100;
      work.checked = next;
      if (next < view.state.doc.childCount) timer = setTimeout(piece, 30);
    };
    if (!off.includes("spelling")) timer = setTimeout(piece, 400);
    let changed = 0;
    return {
      update(now, before) {
        if (before.doc === now.state.doc) return;
        clearTimeout(changed);
        changed = setTimeout(() => timed("spelling again", () => check(now.state.selection.$from.index(0), 1)), 300);
      },
      destroy() { clearTimeout(timer); clearTimeout(changed); },
    };
  },
});

/** Block elements measured in pieces, for a table of heights such as handles and comments at the side use. */
const measured = new Plugin({
  view(view) {
    const heights = [];
    let next = 0;
    const piece = () => {
      timed("measure", () => {
        const { children } = view.dom;
        const end = Math.min(children.length, next + 200);
        for (; next < end; next++) {
          const box = children[next].getBoundingClientRect();
          heights[next] = [box.top, box.height];
        }
        work.measured = next;
      });
      if (next < view.dom.children.length) timer = setTimeout(piece, 16);
    };
    let timer = off.includes("measure") ? 0 : setTimeout(piece, 300);
    return { destroy: () => clearTimeout(timer) };
  },
});

const saved = new Plugin({
  view() {
    let timer = 0;
    return {
      update(view, before) {
        if (timer !== 0 || before.doc === view.state.doc || off.includes("save")) return;
        timer = setTimeout(() => {
          timer = 0;
          const { doc, schema } = view.state;
          work.json = timed("save as JSON", () => JSON.stringify(doc.toJSON())).length;
          const holder = document.createElement("div");
          timed("save: elements", () => holder.append(DOMSerializer.fromSchema(schema).serializeFragment(doc.content)));
          work.html = timed("save: HTML", () => holder.innerHTML).length;
          work.saves++;
        }, 2000);
      },
      destroy: () => clearTimeout(timer),
    };
  },
});

globalThis.editorPlugins = [misspelled, measured, saved];

/** Each input with the time at which its frame ended. The driver reads and empties the list. */
const inputs = globalThis.inputs = [];
const wall = time => performance.timeOrigin + time;
for (const type of ["keydown", "mousedown"]) {
  addEventListener(type, event => {
    const input = { type, key: event.key ?? "", arrived: wall(event.timeStamp), handled: wall(performance.now()) };
    requestAnimationFrame(() => {
      input.frame = wall(performance.now());
      const { port1, port2 } = new MessageChannel();
      port1.onmessage = () => { input.done = wall(performance.now()); inputs.push(input); };
      port2.postMessage(0);
    });
  }, true);
}
