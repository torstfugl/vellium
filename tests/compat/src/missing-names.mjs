#!/usr/bin/env node
// SPDX-License-Identifier: MIT
// Prints which names Chromium has on `window` and on the interfaces there that
// Vellium lacks, for those that the packages of the apps use, and how many of
// the packages use each. A list to choose from, not a test: a name can stand
// behind a check for it, and a member such as `size` can be that of anything.
//
// Usage: node tests/compat/src/missing-names.mjs [--all] [--json]
//   --all   also prints the names that no package uses
//   --json  prints { globals, members } with the packages by name
// It needs built `vellium` and `vellium-runtime`, as the tests do.

import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { inBoth, result } from "./same-page.mjs";

const root = fileURLToPath(new URL("../../../", import.meta.url));

/** Runs in the page: the globals, and the members that each interface or an object of it has. */
async function readNames() {
  const globals = Object.getOwnPropertyNames(window), members = {};
  for (const name of globals) {
    let type;
    try { type = window[name]; } catch { continue; }
    if (typeof type !== "function" || typeof type.prototype !== "object" || type.prototype === null || !/^[A-Z]/.test(name)) continue;
    const found = new Set();
    for (let at = type.prototype; at !== null && at !== Object.prototype; at = Object.getPrototypeOf(at)) {
      for (const key of Object.getOwnPropertyNames(at)) if (key !== "constructor") found.add(key);
    }
    members[name] = [...found];
  }
  // What stands on an object itself here can stand on its interface in Chromium.
  const see = (object, name = object?.constructor?.name) => {
    if (members[name] === undefined) return;
    const seen = new Set(members[name]);
    for (let at = object; at !== null && at !== Object.prototype; at = Object.getPrototypeOf(at)) {
      for (const key of Object.getOwnPropertyNames(at)) if (key !== "constructor") seen.add(key);
    }
    members[name] = [...seen];
  };
  for (const [name, object] of [["Window", window], ["Document", document], ["Navigator", navigator], ["Performance", performance], ["Screen", screen]]) see(object, name);
  for (const name of Object.keys(members)) {
    for (const from of [[], ["x"], ["x", { promise: Promise.resolve(), reason: 1 }], ["data:,x"]]) {
      if (/^(?:Worker|WebSocket|EventSource|Notification|RTC.*|Presentation.*)$/.test(name)) break;
      try { see(new window[name](...from), name); break; } catch {}
    }
  }
  const box = document.body.appendChild(document.createElement("div"));
  box.style.cssText = "width: 10px; height: 10px";
  for (const tag of "a area audio br button canvas dialog div fieldset form h1 hr iframe img input label legend li link meta meter ol optgroup option output p param pre progress q script select source span style table tbody td template textarea title tr ul video".split(" ")) see(document.createElement(tag));
  for (const tag of "a circle ellipse g image line path polygon rect svg text textPath tspan use".split(" ")) see(document.createElementNS("http://www.w3.org/2000/svg", tag));
  see(document.createElement("canvas").getContext("2d"), "CanvasRenderingContext2D");
  see(getSelection(), "Selection");
  see(document.implementation.createDocumentType("html", "", ""), "DocumentType");
  see(document.implementation.createDocument(null, "x"), "XMLDocument");
  see(matchMedia("print"), "MediaQueryList");
  see(document.head.appendChild(document.createElement("style")).sheet, "CSSStyleSheet");
  const watched = (Observer, type, start) => new Promise((done) => {
    const observer = new window[Observer]((entries) => { see(entries[0], type); observer.disconnect(); done(entries[0]); });
    start(observer);
  });
  const [, , size] = await Promise.all([
    watched("MutationObserver", "MutationRecord", (observer) => { observer.observe(box, { attributes: true }); box.title = "x"; }),
    watched("IntersectionObserver", "IntersectionObserverEntry", (observer) => observer.observe(box)),
    watched("ResizeObserver", "ResizeObserverEntry", (observer) => observer.observe(box)),
  ]);
  see(size.borderBoxSize[0], "ResizeObserverSize");
  const settled = (request) => new Promise((done, failed) => { request.onsuccess = () => done(request.result); request.onerror = () => failed(request.error); });
  const open = indexedDB.open("names");
  open.onupgradeneeded = () => open.result.createObjectStore("s").createIndex("i", "a");
  const database = await settled(open), transaction = database.transaction("s", "readwrite"), store = transaction.objectStore("s");
  store.put({ a: 1 }, 1);
  const cursor = store.openCursor();
  for (const [object, name] of [[open, "IDBOpenDBRequest"], [database, "IDBDatabase"], [transaction, "IDBTransaction"], [store, "IDBObjectStore"], [store.index("i"), "IDBIndex"], [cursor, "IDBRequest"], [await settled(cursor), "IDBCursorWithValue"]]) see(object, name);
  return { globals, members };
}

/** The packages that the apps depend on, and those that these depend on, with their folders. */
function packages() {
  const found = new Map();
  const visit = (name, from) => {
    if (name.startsWith("@types/")) return;
    let folder = from;
    while (!fs.existsSync(path.join(folder, "node_modules", name, "package.json"))) {
      if (folder === path.dirname(folder)) return;
      folder = path.dirname(folder);
    }
    folder = path.join(folder, "node_modules", name);
    if (found.has(name)) return;
    found.set(name, folder);
    const { dependencies = {} } = JSON.parse(fs.readFileSync(path.join(folder, "package.json"), "utf8"));
    for (const next of Object.keys(dependencies)) visit(next, folder);
  };
  for (const app of fs.readdirSync(path.join(root, "apps"))) {
    const manifest = path.join(root, "apps", app, "package.json");
    if (!fs.existsSync(manifest)) continue;
    for (const name of Object.keys(JSON.parse(fs.readFileSync(manifest, "utf8")).dependencies ?? {})) visit(name, path.dirname(manifest));
  }
  return found;
}

const skipped = /^(?:node_modules|__tests__|tests?|docs?|examples?|demo|umd|src|typings|types)$/;
/** The ways in which code asks for a global: from a window, as a constructor or type, or whether it is there. */
const asks = [
  /\b(?:window|globalThis|self|win|ownerWin\w*|defaultView|global)\??\.\s*([A-Za-z_$][\w$]*)/g,
  /\b(?:new|typeof|instanceof|extends)\s+([A-Za-z_$][\w$]*)/g,
  /["'`]([A-Za-z_$][\w$]*)["'`]\s*in\s+[A-Za-z_$]/g,
];
/** The globals that the scripts of a package ask for, and the words after a dot in them. */
function words(folder) {
  const globals = new Set(), members = new Set();
  const visit = (at) => {
    for (const entry of fs.readdirSync(at, { withFileTypes: true })) {
      const file = path.join(at, entry.name);
      if (entry.isDirectory()) {
        if (!skipped.test(entry.name)) visit(file);
        // The TypeScript in Monaco has the types of all of them as text.
      } else if (/\.[cm]?js$/.test(entry.name) && !/\.min\.|\.test\.|\.spec\.|typescriptServices|ts\.worker|^lib\b/.test(entry.name)) {
        const code = fs.readFileSync(file, "utf8").replace(/\/\*[^]*?\*\/|(?<=^|[\s;{}])\/\/.*$/gm, "");
        for (const ask of asks) for (const [, word] of code.matchAll(ask)) globals.add(word);
        for (const [, word] of code.matchAll(/\.\s*([A-Za-z_$][\w$]*)/g)) members.add(word);
      }
    }
  };
  visit(folder);
  return { globals, members };
}

async function main() {
  const [chromium, vellium] = await inBoth(`<!doctype html><body><script>(${readNames})().then((names) => { window.result = names; }, (error) => { window.result = { error: String(error?.stack ?? error) }; });</script>`, result);
  for (const { error } of [chromium, vellium]) if (error !== undefined) throw new Error(error);
  const used = [...packages()].map(([name, folder]) => ({ name, ...words(folder) }));
  const usersOf = (test) => used.filter(test).map(({ name }) => name).sort();
  const known = new Set(vellium.globals);
  const globals = chromium.globals.filter((name) => !known.has(name) && !/^on|^result$/.test(name))
    .map((name) => ({ name, users: usersOf(({ globals }) => globals.has(name)) }));

  /** The interfaces that lack each member. */
  const missing = new Map();
  for (const [type, names] of Object.entries(chromium.members)) {
    if (!known.has(type) || type === "Window") continue;
    const own = new Set(vellium.members[type]);
    for (const name of names) {
      if (own.has(name)) continue;
      if (!missing.has(name)) missing.set(name, new Set());
      missing.get(name).add(type);
    }
  }
  const members = [...missing].map(([name, types]) => ({ name, types: [...types], users: usersOf(({ members }) => members.has(name)) }));

  const byUse = (a, b) => b.users.length - a.users.length || (a.name < b.name ? -1 : 1);
  const all = process.argv.includes("--all"), shown = (list) => list.filter(({ users }) => all || users.length !== 0).sort(byUse);
  if (process.argv.includes("--json")) {
    console.log(JSON.stringify({ globals: shown(globals), members: shown(members) }, null, 1));
    return;
  }
  const some = (list, most) => list.length <= most ? list.join(", ") : `${list.slice(0, most).join(", ")} and ${list.length - most} more`;
  console.log(`${used.length} packages, ${globals.length} globals and ${members.length} members that Chromium has and Vellium lacks\n`);
  console.log("| Global | Packages | Which |\n| --- | ---: | --- |");
  for (const { name, users } of shown(globals)) console.log(`| \`${name}\` | ${users.length} | ${some(users, 5)} |`);
  console.log("\n| Member | On | Packages | Which |\n| --- | --- | ---: | --- |");
  for (const { name, types, users } of shown(members)) console.log(`| \`${name}\` | ${some(types, 3)} | ${users.length} | ${some(users, 5)} |`);
}

await main();
