// SPDX-License-Identifier: MIT
// The page of editing-random.test.mjs, which also runs in Chromium. It puts one
// of four editors into one of four places and tells their text as one string,
// with a line feed between paragraphs and U+FFFC for an atom.

(() => {
  const css = "body{font:16px/24px monospace;margin:0}p{margin:0 0 6px}ul{margin:0}" +
    ".host{white-space:pre-wrap;outline:none;width:700px}" +
    "textarea,input{font:16px/24px monospace;width:700px;padding:0;border:0;margin:0;display:block}textarea{height:500px;resize:none}";
  const types = ["mousedown", "mouseup", "focus", "focusin", "blur", "scroll", "selectionchange", "keydown", "keyup", "beforeinput", "input",
    "compositionstart", "compositionend", "paste"];
  let slow = {}, kind, host, tree, page, view = null, listening = new AbortController();
  const isField = () => kind === "input" || kind === "textarea";
  const busy = ms => { const until = performance.now() + ms; while (performance.now() < until); };

  function selected() {
    const root = host.getRootNode();
    const { anchorNode, anchorOffset, focusNode, focusOffset } = (root.getSelection ? root : page).getSelection();
    return [anchorNode, anchorOffset, focusNode, focusOffset];
  }

  // ProseMirror looks at the selection 20 ms after it got the focus. A key that
  // moved it just then has no selectionchange yet, and it puts the old one back.
  // That happens in Chromium too. A timer that ran early does not count.
  const { setTimeout: later } = window;
  window.setTimeout = (run, delay, ...rest) => {
    if (delay !== 20 || typeof run !== "function") return later(run, delay, ...rest);
    const set = Date.now();
    return later((...values) => {
      const before = selected();
      run(...values);
      if (Date.now() - set >= delay && selected().some((value, i) => value !== before[i])) random.putBack = true;
    }, delay, ...rest);
  };

  function editor(lines) {
    if (isField()) {
      host = tree.ownerDocument.createElement(kind);
      host.value = lines.join("\n");
      host.spellcheck = false;
      return tree.append(host);
    }
    host = tree.ownerDocument.createElement("div");
    host.className = "host";
    tree.append(host);
    if (kind === "contenteditable") {
      host.contentEditable = "true";
      for (const line of lines) {
        const paragraph = host.appendChild(tree.ownerDocument.createElement("p"));
        paragraph.append(line === "" ? tree.ownerDocument.createElement("br") : line);
      }
      return;
    }
    // The app made the first view. Another one takes its schema and plugins.
    const { state, constructor: View } = window.editor.view;
    const { nodes, marks, text } = { nodes: state.schema.nodes, marks: state.schema.marks, text: state.schema.text.bind(state.schema) };
    const paragraph = line => nodes.paragraph.create(null, line.split(/(@|bold)/).filter(Boolean).map(part =>
      part === "@" ? nodes.mention.create({ name: "bob" }) : text(part, part === "bold" ? [marks.strong.create()] : [])));
    const blocks = [];
    for (const line of lines) {
      if (!line.startsWith("* ")) blocks.push(paragraph(line));
      else {
        const item = nodes.list_item.create(null, paragraph(line.slice(2)));
        const list = blocks.at(-1)?.type === nodes.bullet_list ? blocks.pop() : nodes.bullet_list.create();
        blocks.push(nodes.bullet_list.create(null, [...Array.from({ length: list.childCount }, (_, i) => list.child(i)), item]));
      }
    }
    view = new View({ mount: host }, {
      state: state.constructor.create({ doc: nodes.doc.create(null, blocks), plugins: state.plugins }),
      // An undo takes back edits that came within half a second as one. How
      // long the slow listeners take must not decide that.
      dispatchTransaction(edit) { edit.setTime(1); this.updateState(this.state.apply(edit)); },
    });
  }

  /** The editor's lines, with the node or the position of each. */
  function lines() {
    if (kind !== "prosemirror") return Array.from(host.childNodes, node => ({ node, text: node.textContent }));
    const found = [];
    view.state.doc.descendants((node, at) => {
      if (!node.isTextblock) return true;
      let text = "";
      node.forEach(child => { text += child.isText ? child.text : "\ufffc"; });
      found.push({ at: at + 1, text });
      return false;
    });
    return found;
  }

  function offsetOf(position) {
    let before = 0;
    for (const { at, text } of lines()) {
      if (position <= at + text.length) return before + Math.max(0, position - at);
      before += text.length + 1;
    }
    return before - 1;
  }

  /** The offset of a point in the page, or null for one outside of the editor. */
  function offsetAt(node, offset) {
    if (!node || !host.contains(node)) return null;
    if (kind === "prosemirror") return offsetOf(view.docView.posFromDOM(node, offset, 0));
    const children = [...host.childNodes];
    let before = 0;
    for (const [index, child] of children.entries()) {
      if (node === host && index === offset) return before;
      if (child.contains(node)) {
        const range = host.ownerDocument.createRange();
        range.setStart(child, 0);
        range.setEnd(node, offset);
        return before + range.toString().length;
      }
      before += child.textContent.length + 1;
    }
    return before - 1;
  }

  const frame = () => page === window ? { left: 0, top: 0 } : page.frameElement.getBoundingClientRect();

  /** Where to press for the caret at an offset, or for the character after it. */
  function placeOf(offset, character) {
    if (isField()) {
      const before = host.value.slice(0, offset), line = before.slice(before.lastIndexOf("\n") + 1);
      const box = host.getBoundingClientRect();
      const canvas = document.createElement("canvas").getContext("2d");
      canvas.font = "16px monospace";
      return { x: box.left + canvas.measureText(line).width + (character ? 4 : 0.5) - host.scrollLeft,
        y: box.top + before.split("\n").length * 24 - 12 - host.scrollTop };
    }
    const all = lines();
    let line = 0;
    while (offset > all[line].text.length) offset -= all[line++].text.length + 1;
    if (kind === "prosemirror") {
      const from = view.coordsAtPos(all[line].at + offset, 1);
      const to = character ? view.coordsAtPos(all[line].at + offset + 1, -1) : from;
      // A press on an atom would select it.
      const beside = all[line].text[offset] === "\ufffc" ? -2 : 0.5;
      return { x: from.left + (character ? (to.left - from.left) * 0.4 : beside), y: (from.top + from.bottom) / 2 };
    }
    const range = host.ownerDocument.createRange();
    const walker = host.ownerDocument.createTreeWalker(all[line].node, NodeFilter.SHOW_TEXT);
    let text = walker.nextNode();
    while (text && offset > text.length) { offset -= text.length; text = walker.nextNode(); }
    if (!text) {
      const box = all[line].node.getBoundingClientRect();
      return { x: box.left + 1, y: box.top + box.height / 2 };
    }
    const atEnd = offset === text.length;
    range.setStart(text, atEnd ? offset - 1 : offset);
    range.setEnd(text, atEnd ? offset : offset + 1);
    const box = range.getBoundingClientRect();
    return { x: atEnd ? box.right + 0.5 : box.left + (character ? box.width * 0.4 : 0.5), y: (box.top + box.bottom) / 2 };
  }

  globalThis.random = {
    ready: false,
    putBack: false,
    set slow(value) { slow = value; },
    async load(editorKind, place, text) {
      this.ready = false;
      view?.destroy();
      view = null;
      slow = {};
      kind = editorKind;
      listening.abort();
      listening = new AbortController();
      const style = document.createElement("style");
      style.textContent = css;
      const outside = document.createElement("button");
      outside.style.cssText = "position:fixed;top:0;right:0;width:60px;height:30px";
      document.body.replaceChildren(style, outside);
      page = window;
      if (place === "frame") {
        const element = document.createElement("iframe");
        element.style.cssText = "width:740px;height:500px;border:0;display:block;margin-top:20px";
        element.srcdoc = `<!doctype html><meta charset=utf-8><style>${css}</style><body></body>`;
        document.body.append(element);
        await new Promise(done => { element.onload = done; });
        page = element.contentWindow;
        tree = element.contentDocument.body;
      } else {
        tree = document.body.appendChild(document.createElement("div"));
        if (place === "scroller") tree.style.cssText = "height:400px;overflow:auto;width:740px;margin-top:40px";
        if (place === "shadow") {
          const root = tree.attachShadow({ mode: "open" });
          tree = document.createElement("div");
          root.append(style.cloneNode(true), tree);
        }
      }
      editor(text);
      for (const type of types) page.document.addEventListener(type, () => busy(slow[type] ?? 0), { capture: true, signal: listening.signal });
      this.ready = true;
    },
    read() {
      const root = host.getRootNode();
      const focused = root.activeElement === host;
      if (isField()) {
        const ends = [host.selectionStart, host.selectionEnd];
        return { text: host.value, selection: host.selectionDirection === "backward" ? ends.reverse() : ends, focused };
      }
      const own = (root.getSelection ? root : page).getSelection();
      const shown = [offsetAt(own.anchorNode, own.anchorOffset), offsetAt(own.focusNode, own.focusOffset)];
      const text = lines().map(line => line.text).join("\n");
      if (kind === "contenteditable") return { text, selection: shown, focused, html: host.innerHTML };
      const { anchor, head } = view.state.selection;
      return { text, selection: [offsetOf(anchor), offsetOf(head)], focused, shown: focused ? shown : null,
        page: lines().map(({ at }) => view.nodeDOM(at - 1).textContent.replaceAll("@bob", "\ufffc")).join("\n") };
    },
    place(offset, character) {
      const { left, top } = frame();
      const { x, y } = placeOf(offset, character);
      const around = tree.scrollHeight > tree.clientHeight && page === window && tree !== document.body ? tree.getBoundingClientRect() : { top: 0, bottom: page.innerHeight };
      const box = host.getBoundingClientRect();
      const seen = y > Math.max(box.top, around.top, 0) + 10 && y < Math.min(box.bottom, around.bottom, page.innerHeight, innerHeight - top) - 10;
      return seen && x >= 0 && x < 690 ? { x: left + x, y: top + y } : null;
    },
    scrolled: () => [scrollY, page.scrollY, host.scrollTop, tree.scrollTop].join(),
    /** Longer than the timers in which an editor looks at the selection again. */
    rest() { this.rested = false; setTimeout(() => { this.rested = true; }, 60); },
    /** What comes in now waits for a long task. */
    block(ms) { setTimeout(() => busy(ms), 0); },
  };
})();
