// SPDX-License-Identifier: MIT

import assert from "node:assert/strict";
import { parseFragment } from "parse5";
import { Opcode, RECORD_BYTES } from "@vellium/dom/journal";
import { inOrder } from "./fragment.js";
import { parsed } from "./parsing-window.js";

const HTML = "http://www.w3.org/1999/xhtml";
const slotOf = id => id & 0xffffff;

/** The tree and the text that an engine would have after the journal it was sent, and the calls for its nodes. */
export class Engine {
  nodes = new Map([[1, { type: 9, children: [], parent: 0 }]]);
  slots = new Set([1]);
  /** How many nodes it made without records. */
  made = 0;
  /** How many of them have no object in script. */
  withoutObject = 0;
  #atoms = new Map();
  #plain = { elements: new Set(), special: new Set() };
  #waiting;

  /** With `fewest` plain nodes in a fragment it makes them itself. */
  constructor(fewest = Infinity) {
    this.bindings = {
      parseFragment: (html, _context, _inForm, defer) => {
        const nodes = parseFragment(html).childNodes.map(parsed);
        const plain = this.#plainIn(nodes);
        if (!defer || plain.size < fewest) return inOrder(nodes);
        const names = new Map(), given = [];
        const add = (kind, name) => names.set(`${kind} ${name}`, [kind, name]);
        for (const { localName, namespace, attrs } of plain) {
          if (localName === undefined) continue;
          add(1, localName);
          add(4, namespace);
          for (const { localName: name, value } of attrs) {
            add(2, name);
            if (name === "id" || name === "name") given.push(value);
          }
        }
        this.#waiting = { nodes, plain, names: [...names.values()] };
        return [-1, plain.size, names.size, ...[...names.values()].flat(), given.length, ...given];
      },
      deferNodes: (elements, special) => { this.#plain = { elements: new Set(elements), special: new Set(special) }; },
      createParsed: (ids, atoms) => this.#createParsed([...ids], [...atoms]),
      parsedChildren: id => {
        const { children } = this.get(id);
        return [children.length, ...children.flatMap(child => this.#list(child, [...this.below(id)].length <= 8))];
      },
      parsedIds: id => Uint32Array.from(this.below(id)),
      parsedAncestors: id => {
        const above = [];
        for (let node = this.nodes.get(id); node?.parent; node = this.get(node.parent)) above.push(node.parent);
        return above;
      },
      parsedGone: count => { this.withoutObject -= count; },
      query() { return null; },
      scrollOffset() { return { left: 0, top: 0 }; },
      queryNumber() { return 0; },
      postTask(callback) { callback(); },
    };
  }

  /** The plain trees of a fragment. */
  #plainIn(nodes, plain = new Set()) {
    const visit = node => {
      if (node.kind !== "element") {
        plain.add(node);
        return true;
      }
      const all = node.children.map(visit).every(Boolean);
      const isPlain = all && node.prefix === null && (node.namespace !== HTML || this.#plain.elements.has(node.localName)) &&
        node.attrs.every(({ namespace, prefix, localName }) => namespace === null && prefix === null && !this.#plain.special.has(localName));
      if (isPlain) plain.add(node);
      return isPlain;
    };
    for (const node of nodes) visit(node);
    return plain;
  }

  #createParsed(ids, atoms) {
    const { nodes, plain, names } = this.#waiting;
    this.#waiting = undefined;
    assert.equal(ids.length, plain.size);
    assert.deepEqual(atoms.map(atom => this.#atoms.get(atom)), names.map(([kind, text]) => ({ kind, text })));
    this.made += ids.length;
    this.withoutObject += ids.length;
    const make = (node, parent) => {
      const id = ids.shift();
      const { kind, localName, namespace, value } = node;
      this.create(id, { type: kind === "text" ? 3 : kind === "comment" ? 8 : 1, name: localName, namespace, text: value }, parent);
      for (const attr of node.attrs ?? []) this.get(id).attrs.set(attr.localName, attr.value);
      this.get(id).children = (node.children ?? []).map(child => make(child, id));
      return id;
    };
    const list = nodes => [nodes.length, ...nodes.flatMap(node => {
      if (plain.has(node)) return this.#list(make(node, 0), false);
      const own = inOrder([{ ...node, children: [] }]);
      return [...own.slice(1, -1), ...list(node.children)];
    })];
    const result = list(nodes);
    assert.equal(ids.length, 0);
    return result;
  }

  #list(id, deep) {
    const { type, name, namespace, attrs, text, children } = this.get(id);
    this.withoutObject--;
    if (type !== 1) return [0, id, type, text];
    const own = namespace === HTML ? [1, name] : [2, namespace, name, null];
    const below = children.length === 0 ? [0] : deep ? [children.length, ...children.flatMap(child => this.#list(child, true))] : [-1];
    return [0, id, ...own, attrs.size, ...[...attrs].flat(), ...below];
  }

  *below(id) {
    for (const child of this.get(id).children) {
      yield child;
      yield* this.below(child);
    }
  }

  get(id) {
    const node = this.nodes.get(id);
    assert.ok(node, `the engine does not know node ${id}`);
    return node;
  }

  unlink(id) {
    const node = this.get(id);
    if (node.parent === 0) return;
    const { children } = this.get(node.parent);
    children.splice(children.indexOf(id), 1);
    node.parent = 0;
  }

  create(id, what = {}, parent = 0) {
    assert.ok(!this.slots.has(slotOf(id)), `the slot of ${id} is in use`);
    this.slots.add(slotOf(id));
    this.nodes.set(id, { ...what, attrs: new Map(), children: [], parent });
  }

  apply(buffer, length) {
    const view = new DataView(buffer, 0, length);
    const bytes = view.getUint32(0, true), count = view.getUint32(4, true);
    const offsets = 16 + bytes, units = offsets + (count + 1) * 4;
    const string = index => {
      const [from, to] = [index, index + 1].map(at => view.getUint32(offsets + at * 4, true));
      let text = "";
      for (let unit = from; unit < to; unit++) text += String.fromCharCode(view.getUint16(units + unit * 2, true));
      return text;
    };
    const atom = id => {
      const known = this.#atoms.get(id);
      assert.ok(known, `the engine does not know atom ${id}`);
      return known.text.slice(known.text.lastIndexOf("\0") + 1);
    };
    for (let at = 16; at < 16 + bytes; at += RECORD_BYTES) {
      const [a, b, c] = [4, 8, 12].map(offset => view.getUint32(at + offset, true));
      switch (view.getUint8(at)) {
        case Opcode.DefineAtom: this.#atoms.set(a, { kind: c, text: string(b) }); break;
        case Opcode.CreateElement: this.create(a, { type: 1, name: atom(b), namespace: c === 0 ? null : atom(c) }); break;
        case Opcode.CreateText: this.create(a, { type: 3, text: string(b) }); break;
        case Opcode.CreateNode: this.create(a, { type: b, text: b === 8 || b === 10 ? string(c) : undefined }); break;
        case Opcode.AttachShadow:
          this.create(a, { type: 11 });
          this.get(b).shadow = a;
          break;
        case Opcode.Insert: {
          this.unlink(b);
          const { children } = this.get(a);
          children.splice(c === 0 ? children.length : children.indexOf(c), 0, b);
          this.get(b).parent = a;
          break;
        }
        case Opcode.Remove:
          assert.equal(this.get(b).parent, a);
          this.unlink(b);
          break;
        case Opcode.SetAttr: this.get(a).attrs.set(atom(b), string(c)); break;
        case Opcode.RemoveAttr: this.get(a).attrs.delete(atom(b)); break;
        case Opcode.SetText: this.get(a).text = string(b); break;
        case Opcode.Release: {
          this.unlink(a);
          for (const child of this.get(a).children) this.get(child).parent = 0;
          this.nodes.delete(a);
          this.slots.delete(slotOf(a));
          break;
        }
        default: break;
      }
    }
    return bytes / RECORD_BYTES;
  }

  /** The tree below and with a node. */
  tree(id) {
    const { type, name, attrs, text, children } = this.get(id);
    return type === 1 ? [name, Object.fromEntries(attrs), ...children.map(child => this.tree(child))] :
      type === 3 ? text : [type, text, ...children.map(child => this.tree(child))];
  }
}
