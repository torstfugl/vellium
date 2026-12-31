// SPDX-License-Identifier: MIT
// Files of the user, which are read only when a script asks for their contents. The expected values are Chromium's.

import assert from "node:assert/strict";
import test from "node:test";
import { DragController, installDOM } from "@vellium/dom";
import { diskFile } from "../dist/fetch.js";
import { installTransport } from "../dist/transport.js";
import { installDisk } from "./fixtures/disk.js";

function page() {
  const global = {};
  const document = installDOM(global);
  const disk = installDisk(global, document);
  const controller = new DragController(document, { postTask: callback => setTimeout(callback) });
  const file = (name, contents, path = "") => diskFile(global, [...disk.info({ name, contents }).slice(0, 6), path]);
  return { global, document, disk, controller, file };
}
const failing = name => Object.assign(new Error(), { name, length: 5 });
const drained = () => new Promise(resolve => setTimeout(resolve, 5));

test("a file is read in the ranges that a script asks for, and slices read nothing", async () => {
  const { global: { Blob, File }, disk, file } = page();
  const digits = file("digits.txt", "0123456789");
  assert.deepEqual([digits.name, digits.size, digits.type, digits.lastModified, digits.webkitRelativePath, digits instanceof File],
    ["digits.txt", 10, "text/plain", 1000, "", true]);
  const middle = digits.slice(2, -2, "a/b").slice(1), mixed = new Blob(["<", middle, digits.slice(9), "|", ">"]);
  assert.deepEqual([middle.size, middle.type, mixed.size, digits.slice(20).size, digits.slice(-3, -1).size], [5, "", 9, 0, 2]);
  assert.deepEqual(disk.reads, []);
  assert.equal(await mixed.text(), "<345679|>");
  assert.deepEqual(disk.reads.splice(0), [["digits.txt", 3, 8], ["digits.txt", 9, 10]]);
  assert.equal(await mixed.slice(3, 8).text(), "5679|");
  assert.deepEqual(new Uint8Array(await digits.slice(0, 2).arrayBuffer()), Uint8Array.of(48, 49));
  assert.deepEqual(await digits.slice(-1).bytes(), Uint8Array.of(57));
  assert.equal(await new File([digits, "!"], "copy").text(), "0123456789!");
});

test("random slices of data on disk and in memory read what the same slices of a text are", async () => {
  const { global: { Blob }, file } = page();
  let seed = 7;
  const random = limit => (seed = seed * 48271 % 2147483647) % limit;
  for (let round = 0; round < 300; round++) {
    let text = "", blob = new Blob();
    for (let step = 0; step < 6; step++) {
      const more = Array.from({ length: random(8) }, () => String.fromCharCode(97 + random(26))).join("");
      const part = random(2) ? file("part", more) : more;
      [text, blob] = random(2) ? [text + more, new Blob([blob, part])] : [more + text, new Blob([part, blob])];
      if (random(3) === 0) {
        const range = [random(30) - 15, random(2) ? random(30) - 15 : undefined];
        [text, blob] = [text.slice(...range), blob.slice(...range)];
      }
    }
    assert.deepEqual([blob.size, await blob.text()], [text.length, text], `round ${round}`);
  }
});

test("streams, bodies and readers get the contents of a file", async () => {
  const { global: { Response, Request, FileReader, FormData, Blob, URL, fetch }, disk, file } = page();
  const long = "x".repeat(600_000), big = file("big.txt", long, "folder/big.txt");
  const chunks = [];
  for await (const chunk of big.stream()) chunks.push(chunk.length);
  assert.deepEqual(chunks, [262144, 262144, 75712]);
  assert.equal((await new Response(big).text()).length, 600_000);
  assert.equal((await new Request("/", { method: "POST", body: big }).clone().text()).length, 600_000);

  disk.reads.length = 0;
  const form = new FormData();
  form.append("a", "b");
  form.append("file", big);
  form.append("slice", big.slice(0, 1));
  void fetch("/", { method: "POST", body: form });
  void fetch("/", { method: "POST", body: big });
  URL.createObjectURL(big);
  await drained();
  assert.deepEqual(disk.reads, [], "the host reads what it sends");
  const [[, multipart], [, body, type], [, registered]] = disk.sent;
  assert.match(new TextDecoder().decode(multipart[0]), /name="file"; filename="folder\/big.txt"\r\nContent-Type: text\/plain\r\n\r\n$/);
  assert.deepEqual([multipart[1], body, type, registered].map(value => value.slice?.(1, 3) ?? value)[0], [0, 600_000]);
  assert.match(new TextDecoder().decode(multipart[2]), /filename="blob"\r\nContent-Type: application\/octet-stream/);
  assert.deepEqual([body.length, body[0][2], type, registered[0][2]], [1, 600_000, "text/plain", 600_000]);

  const events = [];
  const read = (blob, method = "readAsText") => new Promise(resolve => {
    const reader = new FileReader();
    for (const type of ["loadstart", "progress", "load", "error", "abort", "loadend"]) {
      reader.addEventListener(type, event => {
        events.push(`${type} ${event.loaded}/${event.total}`);
        if (type === "loadend") resolve(reader);
      });
    }
    reader[method](blob);
  });
  assert.equal((await read(file("a.txt", "hello"), "readAsDataURL")).result, "data:text/plain;base64,aGVsbG8=");
  assert.deepEqual(events.splice(0), ["loadstart 0/5", "progress 5/5", "load 5/5", "loadend 5/5"]);
  const failed = await read(file("gone.txt", failing("NotFoundError")));
  assert.deepEqual([failed.result, failed.error.name, failed.readyState], [null, "NotFoundError", 2]);
  assert.deepEqual(events, ["error 0/0", "loadend 0/0"]);
  assert.equal(await new Blob([file("empty.txt", "")]).text(), "");
});

test("a file that changed or is gone cannot be read", async () => {
  const { global: { File, Response }, file } = page();
  for (const name of ["NotReadableError", "NotFoundError"]) {
    const lost = file("lost.txt", failing(name));
    assert.equal(lost.size, 5);
    for (const blob of [lost, lost.slice(1, 2), new File([lost, "!"], "copy")]) {
      for (const method of ["text", "arrayBuffer", "bytes"]) await assert.rejects(blob[method](), { name });
    }
    await assert.rejects(lost.stream().getReader().read(), { name: "TypeError", message: "network error" });
    await assert.rejects(new Response(lost).text(), { name: "TypeError", message: "Failed to fetch" });
  }
});

const tree = { "a.txt": "a", sub: { "one.js": "one", deep: { "x.txt": "x" } }, empty: {}, other: { k: "k" } };

function picker({ document }, attributes) {
  const input = document.body.appendChild(document.createElement("input"));
  input.setAttribute("type", "file");
  for (const name of attributes) input.setAttribute(name, "");
  const events = [];
  for (const type of ["input", "change", "cancel"]) {
    input.addEventListener(type, event => events.push([type, event.bubbles, event.composed, input.files.length].join(" ")));
  }
  return { input, events, paths: () => [...input.files].map(file => file.webkitRelativePath || file.name) };
}

test("a file input with webkitdirectory asks for a folder and gets the files below it", async () => {
  const scope = page();
  const { input, events, paths } = picker(scope, ["webkitdirectory"]);
  assert.deepEqual([input.webkitdirectory, "webkitdirectory" in scope.document.createElement("div")], [true, false]);
  const open = async nodes => {
    scope.disk.choose(nodes);
    input.click();
    await drained();
  };
  input.accept = ".js";
  await open([{ name: "tree", contents: tree }]);
  assert.deepEqual(scope.disk.sent, [["open", [".js"], false, true]]);
  assert.deepEqual(paths(), ["tree/a.txt", "tree/other/k", "tree/sub/one.js", "tree/sub/deep/x.txt"]);
  assert.deepEqual(events.splice(0), ["input true true 4", "change true false 4"]);
  assert.equal(input.value, "C:\\fakepath\\a.txt");
  assert.equal(await input.files[3].text(), "x");
  assert.deepEqual(scope.disk.reads, [["x.txt", 0, 1]]);
  await open(null);
  assert.deepEqual(events.splice(0), ["cancel true false 4"]);
  await open([{ name: "empty", contents: {} }]);
  assert.deepEqual(events, ["input true true 0", "change true false 0"]);
  input.webkitdirectory = false;
  assert.equal(input.hasAttribute("webkitdirectory"), false);
});

test("choosing the same file again is a cancel", async () => {
  const scope = page();
  const { input, events } = picker(scope, []);
  for (const contents of ["one", "one", "two"]) {
    scope.disk.choose([{ name: "a.txt", contents }]);
    input.click();
    await drained();
  }
  assert.deepEqual(events, ["input true true 1", "change true false 1", "cancel true false 1", "input true true 1", "change true false 1"]);
  assert.deepEqual(input.webkitEntries, []);
});

test("folders and files dropped on file inputs", async () => {
  const scope = page();
  const { controller, disk } = scope;
  const drop = async (input, ...nodes) => {
    const taken = controller.externalDrop(input, nodes.map(node => disk.info(node)), { clientX: 1, clientY: 1 }, 1);
    await drained();
    return taken;
  };
  const folder = { name: "tree", contents: tree }, file = { name: "f.txt", contents: "f" };
  const one = picker(scope, []), many = picker(scope, ["multiple"]), directory = picker(scope, ["webkitdirectory", "multiple"]);

  assert.equal(await drop(directory.input, folder, file), true);
  assert.equal(directory.paths().length, 4);
  assert.deepEqual(directory.input.webkitEntries, []);
  await drop(directory.input, file, folder);
  assert.deepEqual(directory.events, ["input true true 4", "change true false 4", "cancel true false 4"]);

  assert.equal(await drop(one.input, file, folder), false, "one input takes one file");
  assert.deepEqual(one.events, []);
  assert.equal(await drop(one.input, folder), true);
  assert.deepEqual([one.paths(), one.input.files[0].size, one.input.webkitEntries.map(entry => entry.fullPath)], [["tree"], 4096, ["/tree"]]);
  await assert.rejects(one.input.files[0].text(), { name: "NotFoundError" });
  await drop(many.input, file, folder);
  assert.deepEqual([many.paths(), many.input.webkitEntries.map(entry => entry.isFile)], [["f.txt", "tree"], [true, false]]);
});

function dropped(scope, ...nodes) {
  const zone = scope.document.body.appendChild(scope.document.createElement("div"));
  const seen = {};
  zone.addEventListener("dragover", event => {
    event.preventDefault();
    seen.over = [...event.dataTransfer.items].map(item => [item.kind, item.type, item.webkitGetAsEntry()]);
  });
  zone.addEventListener("drop", event => {
    event.preventDefault();
    [seen.item] = event.dataTransfer.items;
    seen.fresh = seen.item.webkitGetAsEntry() !== seen.item.webkitGetAsEntry();
    seen.entries = [...event.dataTransfer.items].map(item => item.webkitGetAsEntry());
  });
  scope.controller.externalDrop(zone, nodes.map(node => scope.disk.info(node)), { clientX: 1, clientY: 1 }, 1);
  return seen;
}
const call = (target, method, ...args) => new Promise((resolve, reject) => target[method](...args, resolve, reject));

test("entries of dropped files and folders live on after the drop", async () => {
  const scope = page();
  const { global: { DataTransfer, File } } = scope;
  const { item, entries: [file, folder], over, fresh } = dropped(scope, { name: "f.txt", contents: "f" }, { name: "tree", contents: tree });
  assert.deepEqual(over, [["file", "text/plain", null], ["file", "", null]]);
  assert.deepEqual([fresh, item.webkitGetAsEntry()], [true, null]);
  const transfer = new DataTransfer();
  assert.equal(transfer.items.add("text", "text/plain").webkitGetAsEntry(), null);
  assert.equal(transfer.items.add(new File([], "own")).webkitGetAsEntry(), null);

  assert.deepEqual([file, folder].map(entry => [String(entry), entry.name, entry.fullPath, entry.isFile, entry.isDirectory]),
    [["[object FileEntry]", "f.txt", "/f.txt", true, false], ["[object DirectoryEntry]", "tree", "/tree", false, true]]);
  assert.equal(file.constructor, Object);
  assert.equal(file.filesystem, folder.filesystem);
  assert.match(file.filesystem.name, /:Isolated_[0-9A-F]{32}$/);
  const got = await call(file, "file");
  assert.deepEqual([got.name, got.webkitRelativePath, await got.text()], ["f.txt", "", "f"]);
  const { root } = file.filesystem;
  assert.deepEqual([root.name, root.fullPath, root.isDirectory], ["", "/", true]);
  assert.deepEqual((await call(root.createReader(), "readEntries")).map(entry => entry.fullPath), ["/f.txt", "/tree"]);
  assert.equal((await call(folder, "getParent")).fullPath, "/");
  assert.equal((await call(root, "getParent")).fullPath, "/");
  assert.throws(() => file.file(), TypeError);
  assert.throws(() => folder.createReader().readEntries(), TypeError);

  const order = [];
  await new Promise(resolve => {
    folder.createReader().readEntries(() => { order.push("callback"); resolve(); });
    order.push("after the call");
  });
  assert.deepEqual(order, ["after the call", "callback"]);
});

test("paths in dropped folders lead only to what was dropped", async () => {
  const scope = page();
  const { entries: [, folder] } = dropped(scope, { name: "f.txt", contents: "f" }, { name: "tree", contents: tree });
  const find = (method, path, flags = {}) => call(folder, method, path, flags).then(entry => entry.fullPath, error => error.name);
  for (const [method, path, expected] of [
    ["getFile", "sub/one.js", "/tree/sub/one.js"], ["getDirectory", "sub/deep", "/tree/sub/deep"],
    ["getDirectory", "sub/", "/tree/sub"], ["getDirectory", "./sub/../sub", "/tree/sub"], ["getFile", "/tree/a.txt", "/tree/a.txt"],
    ["getFile", "../f.txt", "/f.txt"], ["getFile", "../../../f.txt", "/f.txt"], ["getDirectory", "../../..", "/"],
    ["getDirectory", "", "/tree"], ["getDirectory", null, "/tree"], ["getDirectory", undefined, "/tree"],
    ["getFile", "nope", "NotFoundError"], ["getFile", "a.txt/x", "NotFoundError"], ["getFile", "SUB/one.js", "NotFoundError"],
    ["getFile", "sub", "TypeMismatchError"], ["getDirectory", "a.txt", "TypeMismatchError"],
    ["getFile", "/etc/passwd", "EncodingError"], ["getFile", "../../etc/passwd", "EncodingError"],
  ]) assert.equal(await find(method, path), expected, `${method} ${path}`);
  assert.equal(await find("getFile", "new.txt", { create: true }), "SecurityError");
  assert.equal(folder.getFile("a.txt"), undefined);
});

test("a reader gives entries in batches of 100 until an empty one", async () => {
  const scope = page();
  const contents = Object.fromEntries(Array.from({ length: 250 }, (_, i) => [`${i}.txt`, ""]));
  const { entries: [folder] } = dropped(scope, { name: "big", contents });
  const reader = folder.createReader();
  const first = call(reader, "readEntries"), second = call(reader, "readEntries");
  await assert.rejects(second, { name: "InvalidStateError" });
  const sizes = [(await first).length];
  for (let i = 0; i < 4; i++) sizes.push((await call(reader, "readEntries")).length);
  assert.deepEqual(sizes, [100, 100, 50, 0, 0]);
});

test("a WebSocket sends files in their place among other messages", async () => {
  const scope = page(), global = {};
  const sent = [], listeners = [];
  const bindings = {
    parseURL(input) {
      const { href, protocol, origin, username, password } = new URL(input);
      return { href, protocol, origin, username, password };
    },
    utf8Encode: text => new TextEncoder().encode(text),
    socketOpen(id) { listeners.push(id); },
    socketSend(id, data) { sent.push(typeof data === "string" ? data : new TextDecoder().decode(data)); },
    socketClose(id, code) { sent.push(code); },
  };
  const { dispatch } = installTransport(global, bindings, () => "https://app.test/");
  const open = () => {
    const socket = new global.WebSocket("wss://app.test/");
    dispatch([listeners.at(-1), "open", ""]);
    return socket;
  };
  const socket = open();
  socket.send("first");
  socket.send(scope.file("a.txt", "second"));
  socket.send(Uint8Array.of(51));
  socket.send(scope.file("b.txt", "fourth"));
  socket.close(1000);
  assert.deepEqual([sent, socket.bufferedAmount, socket.readyState], [["first"], 18, 2]);
  await drained();
  assert.deepEqual(sent.splice(0), ["first", "second", "3", "fourth", 1000]);
  open().send(scope.file("gone.txt", failing("NotFoundError")));
  await drained();
  assert.deepEqual(sent, [1001]);
});
