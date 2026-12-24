// SPDX-License-Identifier: MIT
// Movement, presses and edits in editing hosts, as Chromium has them.

import test from "node:test";
import { compareInput } from "./input-parity.mjs";

const host = (html, attributes = "contenteditable") => `<div id=h ${attributes}>${html}</div>`;
const table = (...rows) => `<table><tbody>${rows.map(cells => `<tr>${cells.map(cell => `<td>${cell}</td>`).join("")}</tr>`).join("")}</tbody></table>`;
const options = { skip: process.env.VELLIUM_GPU_TESTS !== "1" || process.platform !== "linux", timeout: 180_000 };
const wrapped = "The quick brown fox jumps over the lazy dog and then sleeps for a while";
const mixed = '<p id=p>alpha beta, foo.bar 3.14 a:b</p><p id=q>second <b>bo</b>ld <a href="#x">link text</a></p>';
const at = (id, offset) => ({ id, at: offset });

test("undo and redo give every edit back", options, () => compareInput([
  "<p>ab|cd</p>", "<p>x <a href=x>li|nk</a> y</p>", "<p>a[b</p><p>mid</p><p>c]d</p>", "<p>a| b</p>", "a|<div>b</div>",
  "<ol><li>a</li><li>|<br></li><li>c</li></ol>",
].map(markup => [host(markup), "Enter", "ctrl+z", "ctrl+y", "ctrl+z"])));

test("deletion keeps tables, rules and the lines it does not touch", options, () => compareInput([
  ...["Backspace", "x"].flatMap(key => [
    table(["a[a", "bb", "c]c"]), table(["a[a", "bb"], ["cc", "dd"], ["ee", "f]f"]), `<p>x[y</p>${table(["aa", "b]b"])}`,
    `${table(["aa", "b[b"])}<p>x]y</p>`, `<p>x[y</p>${table(["aa"])}<p>z]w</p>`,
  ].map(markup => [host(markup), key])),
  [host(table(["[aa", "bb]"])), "Backspace"],
  [host(table(["a|", "b"])), "Delete"],
  [host(table(["a", "|b"])), "Backspace"],
  [host(`<p>a</p>${table(["|b"])}`), "Backspace"],
  [host(`${table(["b"])}<p>|a</p>`), "Backspace"],
  [host("<p>a</p><hr><p>|b</p>"), "Backspace", "Backspace"],
  [host("<p>a|</p><hr><p>b</p>"), "Delete", "Delete"],
  // Only the first line joins the block before it.
  [host("<p>a</p><p>|b<br>c</p>"), "Backspace"],
  [host("<p>a|</p><p>b<br>c</p>"), "Delete"],
  [host("<p>a</p><div>|b<p>c</p></div>"), "Backspace"],
  [host("<p>a</p><p>|<br>c</p>"), "Backspace"],
  [host("<p>a</p><pre>|b\nc</pre>"), "Backspace"],
  [host("<ul><li>a</li><li>|b<ul><li>c</li></ul></li></ul>"), "Backspace"],
  // Whatever the key, a selection is content. A word ends at a line break.
  [host("<p>a[b</p><p>c]d</p>"), "ctrl+Backspace"],
  [host("<p>[ab]</p>"), "ctrl+Delete"],
  [host("<p>a<br>|b</p>"), "Backspace"],
  // The range is beside what goes, in the node that holds it.
  [host("<p>x <a href=x>|link</a> y</p>"), "Backspace"],
  [host("<p>x <a href=x>link|</a> y</p>"), "ctrl+Delete"],
  [host("<p>a<img width=20 height=20>|b</p>"), "ctrl+Backspace"],
]));

test("text and breaks at the edge of formatting go where Chromium puts them", options, () => compareInput([
  [host("<p>a <b>b|</b> c</p>"), "Backspace", "x", "y"],
  [host("<p>a <strong><i>b|</i></strong> c</p>"), "Backspace", "x"],
  [host("<p>a <b>[b]</b> c</p>"), "Backspace", "x"],
  [host("<p>a <a href=x>b|</a> c</p>"), "Backspace", "x"],
  [host("<p>a <b>b|</b> c</p>"), "Backspace", "ArrowLeft", "x"],
  [host("<p>x <a href=x>|link</a> y</p>"), "Enter"],
  [host("<p>x <a href=x>link|</a> y</p>"), "Enter"],
  [host("<p>a <b>b|</b> c</p>"), "Enter"],
  [host("<p>x <a href=x>|link</a> y</p>"), "shift+Enter"],
  [host("<p>x <a href=x>link|</a> y</p>"), "shift+Enter"],
  [host("<p>a <b>b</b>| c</p>"), "shift+Enter"],
  [host("<p><b>|ab</b></p>"), "shift+Enter"],
  [host("<p>a| b</p>"), "shift+Enter"],
  [host("<pre>a\n|b</pre>"), "shift+Enter"],
  [host("<p>ab|</p>", 'contenteditable style="white-space:pre-wrap"'), "shift+Enter", "x"],
]));

test("keys move the caret as in Chromium", options, () => compareInput([
  [host(`<p>|${wrapped}</p><p>second</p>`), "End", "ArrowRight", "End", "Home", "shift+End", "shift+Home"],
  [host(`<p>|${wrapped}</p><p>second</p>`), "PageDown", "PageUp", "shift+PageDown", "shift+PageUp"],
  // Only a key that turns the caret into a selection sends selectstart.
  [host("<p>on|e two</p>"), "shift+ArrowRight", "shift+ArrowRight", "ArrowLeft", "ctrl+shift+ArrowRight"],
  [host("<p>a|b</p>"),
    { run: "host.addEventListener('selectstart', event => event.preventDefault())" }, "shift+ArrowRight"],
  // A block without height holds no caret.
  [host("<p>one |two</p><p></p><p>three four</p>"), "ctrl+ArrowRight", "ctrl+ArrowRight", "ArrowUp"],
  [host("<p>one two|</p><p></p><p>three</p>"), "ArrowRight", "ArrowLeft"],
  // A break that ends its block is no stop of its own.
  ...["ArrowRight", "ArrowLeft", "ctrl+ArrowRight", "ctrl+ArrowLeft"].map(key => [host("<p>ab</p><p>|<br></p><p>cd</p>"), key, key]),
  [host("<p>ab|</p><p><br></p><p>cd</p>"), "ctrl+ArrowRight", "ctrl+ArrowRight"],
  [host("<p>ab</p><p>|<br></p><p>cd</p>"), "shift+ArrowLeft", "shift+ArrowLeft"],
  // After all that a block holds is still on its last line, which is where editors leave the caret.
  ...["Home", "End", "ArrowLeft", "ArrowRight", "ctrl+ArrowLeft"].map(key =>
    [host("<p>ab cd</p><p>ef</p>"), { run: "host.focus(); getSelection().collapse(host.firstChild, 1)" }, key]),
  ...["Home", "End"].map(key => [host("<p>ab<br>cd</p>"), { run: "host.focus(); getSelection().collapse(host.firstChild, 2)" }, key]),
  // Page keys move the end of a selection that they point to.
  ...["PageUp", "PageDown"].flatMap(key => ["<p>[one t]wo</p><p>three</p>", "<p>one two</p><p>t[hr]ee</p>"].map(markup => [host(markup), key])),
  [host("<p>one two</p><p>three</p>"), { run: "host.focus(); getSelection().setBaseAndExtent(host, 0, host, 2)" }, "PageDown"],
  // A page is the height of the host, and ends on the last line that fits.
  ...[0, 28, 60].map(gap => [
    host(Array.from({ length: 9 }, (_, line) => `<p style="margin:0 0 ${gap}px">${line ? "" : "|"}line ${line}</p>`).join("")), "PageDown", "PageUp"]),
  [host(`<p>|${wrapped} ${wrapped}</p><p>end</p>`, 'contenteditable style="height:80px"'), "PageDown", "PageDown", "PageUp"],
  // Where a line wraps at the edge of formatting, the caret is outside the formatting, but on the next line.
  ...["", 'style="white-space:pre-wrap"'].flatMap(style => ["ArrowDown,End,Home,x", "ArrowDown,ArrowDown", "ArrowDown,shift+End", "End,x", "shift+ArrowDown"]
    .map(keys => [host("<p>|aaaa bbbb cccc dddd eee <i>italic more words here to go</i> x</p>", `contenteditable ${style}`), ...keys.split(",")])),
  // Breaks end words, lines and paragraphs.
  [host("<p>|ab<br>cd ef<br><br> gh</p>"), "ctrl+ArrowRight", "ctrl+ArrowRight", "ctrl+ArrowRight", "ctrl+ArrowRight", "ctrl+ArrowRight", "ctrl+ArrowLeft"],
  [host("<pre>|ab  cd\n\n  ef</pre>"), "ctrl+ArrowRight", "ctrl+ArrowRight", "ctrl+ArrowRight", "ctrl+ArrowRight", "ctrl+ArrowRight", "ctrl+ArrowLeft", "ctrl+ArrowLeft"],
  [host("<pre>a|b\n  cd\n\nef</pre>"), "End", "ArrowRight", "End"],
  [host("<p>a|b<br>cd<br><br>ef</p>"), "ctrl+ArrowDown", "ctrl+ArrowDown"],
  [host(`${table(["a|a", "bb"], ["cc", "dd"])}<p>end</p>`), "ctrl+ArrowDown"],
  // Words are ICU's, which split at a full stop between letters.
  ...["ab.cd x", "ab:cd x", "ab\u2019cd x", "12.34 x", "12:34 x"].map(text => [host(`|${text}`), "ctrl+ArrowRight"]),
  // A caret at the start of a node is after what stands before it.
  [host("<p>a|b <b>bold</b></p>"), "ArrowRight", "ArrowRight", "shift+ArrowRight", "ArrowLeft"],
  [host("<p>a|b<img width=20 height=20>cd</p>"), "ArrowRight", "ArrowRight"],
]));

test("presses select as in Chromium", options, () => compareInput([
  ...[0, 6, 10, 12, 15, 16, 20].flatMap(offset => [1, 2, 3].map(count => [host(mixed), { click: at("p", offset), count }])),
  ...[7, 9, 13].flatMap(offset => [1, 2].map(count => [host(mixed), { click: at("q", offset), count }])),
  // Shift goes on by what the click before it took.
  ...[1, 2, 3].map(count => [host(mixed), { click: at("p", 8), count }, { click: at("q", 4), hold: "shift" }, { click: at("p", 2), hold: "shift" }]),
  // The other button moves the caret, but not off the selection it presses on.
  [host(mixed), { click: at("p", 4) }, { click: at("p", 9), button: 2 }],
  [host(mixed), { click: at("p", 8), count: 2 }, { click: at("p", 7), button: 2 }],
  // Text of the page itself.
  [`<p id=p>alpha beta</p>`, { click: at("p", 8), count: 2 }, "shift+ArrowRight", "shift+ArrowLeft"],
  [`<p id=p>alpha beta</p>`, { click: at("p", 8), count: 2 }, { click: at("p", 7) }],
]));

test("copied and pasted formatting is Chromium's", options, () => compareInput([
  ...["<p>x <a href=http://x.test/>l[in]k</a> y</p>", "<p>x <b>[bold]</b> y</p>", "<ul><li>a[a</li><li>b]b</li></ul><p>x</p>"]
    .map(markup => [host(markup), "ctrl+c", { run: "getSelection().selectAllChildren(host); getSelection().collapseToEnd()" }, "ctrl+v"]),
  ...["<p>a<b>x|y</b></p>", "<p>a<a href=http://a.test/>x|</a>b</p>", "<ul><li>x|y</li></ul>", "<ul><li>|<br></li><li>z</li></ul>", "<p>x|y</p>"]
    .flatMap(markup => ["<b>T</b>", "<a href=http://t.test/>T</a>", "<ul><li>T</li><li>U</li></ul>"].map(html => [host(markup), { paste: html }])),
  // Without its formatting, and with the other keys Windows and Linux have.
  [host("<p>a[b]c</p>"), "ctrl+c", "ctrl+shift+v"],
  [host("<p>a[b]c</p>"), "ctrl+Insert", "shift+Delete", "shift+Insert"],
  ["<input id=h type=password value='a[b]c'>", "ctrl+c", "ctrl+x"],
  // Slate reads the lines of what is copied from a container that is not displayed.
  ["<div hidden><p id=p>a</p><ul><li id=l>b</li></ul></div><div id=h></div>",
    { run: "host.textContent = ['p', 'l'].map(id => getComputedStyle(document.getElementById(id)).display)" }],
].map(([markup, ...steps]) => [markup, ...steps, { run: "log.length = 0" }])));

test("a composition ends where it is and is one step to undo", options, () => compareInput([
  [host("<p>a|b</p>"), { compose: "한" }, { commit: "한" }, { compose: "그" }, { commit: "그" }, " ", { compose: "a" }, { commit: "ab" }, "ctrl+z"],
]));

test("text over a selection is the last change, in the node Chromium types in", options, () => compareInput([
  "<p>a[b <b>c</b> d]e</p>", "<p>[ab <b>c</b> d]e</p>", "<p>a <b>[b</b> c]d</p>", "<p>a[b</p><p>c]d</p>", "<p>[ab</p><p>c]d</p>", "<p>|<br></p>",
].flatMap(markup => [{ compose: "に" }, "x"].map(step => [host(markup), {
  run: `new MutationObserver(records => {
    const last = records.findLast(record => record.type === "characterData")?.target;
    log.push(["last change", last?.data, [...host.querySelectorAll("*")].flatMap(each => [...each.childNodes]).filter(node => node.nodeType === 3).map(node => node.data)]);
  }).observe(host, { subtree: true, childList: true, characterData: true })`,
}, step]))));
