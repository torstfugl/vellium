// SPDX-License-Identifier: MIT
// A host with files of its own, for tests of what a page does with them.

import { installFiles, installFormData, installPlatform } from "@vellium/dom";
import { createFetch } from "../../dist/fetch.js";

/**
 * A folder is an object of names and what they hold, a file is a text. `reads` logs the ranges that are read. A file
 * whose text is an Error of a certain name cannot be read.
 */
export function installDisk(global, document) {
  const listeners = new Map();
  const reads = [], sent = [];
  let next = 0, dialog = null;
  const answer = (id, ...events) => queueMicrotask(() => {
    for (const [kind, payload = null] of events) listeners.get(id)?.(kind, payload);
  });
  const info = (node, path = "") => {
    const folder = typeof node.contents !== "string" && !(node.contents instanceof Error);
    const extension = /\.(\w+)$/.exec(node.name)?.[1];
    const type = { txt: "text/plain", png: "image/png", js: "text/javascript" }[extension] ?? "";
    return [node.name, type, 1000, folder ? 4096 : node.size ?? node.contents.length, node, folder, path];
  };
  const children = node => Object.entries(node.contents).map(([name, contents]) => ({ name, contents }));
  function walk(node, path) {
    const all = children(node), folder = child => info(child)[5];
    return [...all.filter(child => !folder(child)).map(child => info(child, `${path}/${child.name}`)),
      ...all.filter(folder).reverse().flatMap(child => walk(child, `${path}/${child.name}`))];
  }
  const host = {
    parseURL(input, base) {
      try {
        const { href, protocol, username, password } = new URL(input, base ?? "https://app.test/");
        return { href, protocol, username, password };
      } catch { return undefined; }
    },
    utf8Encode: text => new TextEncoder().encode(text),
    utf8Decode: bytes => new TextDecoder().decode(bytes),
    decodeText: bytes => new TextDecoder().decode(bytes),
    base64Encode: bytes => Buffer.from(bytes).toString("base64"),
    postTask: callback => void setTimeout(callback),
    blobRegister(data, type) { sent.push(["url", data, type]); return "blob:https://app.test/1"; },
    fetchStart(id, url, method, headers, body) { sent.push([method, body, Object.fromEntries(headers)["content-type"]]); },
    fetchCredit() {},
    fetchCancel() {},
    fileRead(id, file, start, end) {
      reads.push([file.name, start, end]);
      if (file.contents instanceof Error) answer(id, ["unreadable", file.contents.name]);
      else if (typeof file.contents !== "string") answer(id, ["unreadable", "NotFoundError"]);
      else answer(id, ["read", new TextEncoder().encode(file.contents.slice(start, end))]);
    },
    fileRenew(id, file) {
      if (file.contents instanceof Error) answer(id, ["unreadable", file.contents.name]);
      else answer(id, ["listed", [info(file)]], ["end"]);
    },
    folderList(id, node, deep) {
      if (!info(node)[5]) return answer(id, ["unreadable", "NotFoundError"]);
      const files = deep ? walk(node, node.name) : children(node).map(child => info(child));
      const batches = [];
      for (let i = 0; i < files.length; i += 60) batches.push(["listed", files.slice(i, i + 60)]);
      answer(id, ...batches, ["end"]);
    },
    fileSame: (a, b) => a.name === b.name && a.contents === b.contents,
    fileOpen(id, accept, multiple, folder) {
      sent.push(["open", accept, multiple, folder]);
      const chosen = dialog;
      queueMicrotask(() => reply(id, true, chosen?.map(node => info(node)) ?? null));
    },
  };
  Object.assign(global, createFetch(host, listener => { listeners.set(++next, listener); return next; }, id => listeners.delete(id), global));
  global.URL = class extends URL {};
  installFiles(global, host);
  installFormData(global);
  const reply = document && installPlatform(global, document, host);
  return {
    reads, sent, info,
    /** What the user chooses in the next dialogs. */
    choose(nodes) { dialog = nodes; },
  };
}
