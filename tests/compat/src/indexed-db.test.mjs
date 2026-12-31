// SPDX-License-Identifier: MIT
// IndexedDB with indexes, ranges, in-line and generated keys answers what
// Chromium answers, also for requests by chance.

import assert from "node:assert/strict";
import test from "node:test";
import { gated, inBoth, result } from "./same-page.mjs";

const page = `<!doctype html><meta charset=utf-8><script>${String.raw`
const log = {};
const done = (request) => new Promise((resolve) => {
  request.onsuccess = () => resolve(request.result);
  request.onerror = (event) => { event.preventDefault(); event.stopPropagation(); resolve(request.error.name); };
});
const attempt = (what) => { try { return what(); } catch (error) { return error.name; } };
const open = (name, version, upgrade) => new Promise((resolve) => {
  const request = indexedDB.open(name, version);
  request.onupgradeneeded = (event) => upgrade(request.result, request.transaction, event);
  request.onsuccess = () => resolve(request.result);
  request.onerror = () => resolve(request.error.name);
});
const range = (it) => it && [it.lower, it.upper, it.lowerOpen, it.upperOpen];
const cursor = (request, step) => new Promise((resolve) => {
  const seen = [];
  request.onsuccess = () => {
    const at = request.result;
    if (at === null) { resolve(seen); return; }
    seen.push([at.key, at.primaryKey, "value" in at]);
    step(at, seen.length);
  };
});
(async () => {
  const schema = [];
  const db = await open("notes", 1, (db, transaction) => {
    schema.push(String(db.objectStoreNames), db.objectStoreNames.contains("a"));
    const notes = db.createObjectStore("notes", { keyPath: "id" });
    notes.createIndex("by tag", "tags", { multiEntry: true });
    notes.createIndex("by title", "title", { unique: true });
    notes.createIndex("by place", ["place.x", "place.y"]);
    const counted = db.createObjectStore("counted", { keyPath: "deep.id", autoIncrement: true });
    const plain = db.createObjectStore("plain", { autoIncrement: true });
    db.createObjectStore("bare");
    db.createObjectStore("gone").put("value", "key");
    db.deleteObjectStore("gone");
    schema.push([...db.objectStoreNames], [...notes.indexNames], notes.keyPath, counted.autoIncrement, notes.index("by place").keyPath, notes.index("by tag").multiEntry, notes.index("by title").unique,
      attempt(() => db.createObjectStore("notes")), attempt(() => db.createObjectStore("x", { keyPath: "a b" })), attempt(() => db.createObjectStore("x", { keyPath: "", autoIncrement: true })),
      attempt(() => notes.createIndex("by tag", "tags")), attempt(() => notes.createIndex("x", ["a"], { multiEntry: true })), attempt(() => notes.index("nope")), attempt(() => db.deleteObjectStore("nope")),
      db.objectStoreNames.item(0), db.objectStoreNames[9], String(db.objectStoreNames));
  });
  log.schema = schema;
  const { bound, lowerBound, upperBound, only } = IDBKeyRange;
  log.ranges = [range(bound(1, 5, true)), range(only("a")), range(lowerBound(2)), range(upperBound(3, true)), attempt(() => bound(5, 1)), attempt(() => bound(1, 1, true)), attempt(() => only({})),
    bound(1, 5, true).includes(1), bound(1, 5, true).includes(5), lowerBound(2).includes("text"), attempt(() => new IDBKeyRange())];

  let transaction = db.transaction(["notes", "counted", "plain", "bare"], "readwrite");
  const notes = transaction.objectStore("notes"), counted = transaction.objectStore("counted"), plain = transaction.objectStore("plain");
  const all = [
    { id: 3, title: "c", tags: ["x", "y", "x"], place: { x: 1, y: 2 } }, { id: 1, title: "a", tags: ["y"], place: { x: 1, y: 1 } }, { id: 2, title: "b", tags: "z" },
    { id: "five", title: "e", tags: ["x", {}, null] }, { id: 4, title: 4, tags: [] }, { id: [1, "a"], title: "f", tags: ["y", 5] },
  ];
  log.puts = [];
  for (const note of all) log.puts.push(await done(notes.put(note)));
  log.refused = [attempt(() => notes.put({ id: 9 }, 9)), attempt(() => notes.put({})), attempt(() => notes.put({ id: null })), attempt(() => counted.put(5)), attempt(() => transaction.objectStore("bare").put(1)), attempt(() => notes.get()),
    await done(notes.add({ id: 3, title: "new" })), await done(notes.put({ id: 10, title: "a" })), await done(notes.put({ id: 1, title: "a", tags: ["y", "w"], place: { x: 1, y: 1 } }))];
  log.generated = [await done(counted.put({ a: 1 })), await done(counted.put({ deep: { id: 7 } })), await done(counted.put({ deep: {} })), await done(counted.getAll()),
    await done(plain.put("one")), await done(plain.put("two", 5.5)), await done(plain.put("three")), await done(plain.put("four", "name")), await done(plain.put("five")), await done(plain.getAllKeys())];
  log.reads = [await done(notes.count()), await done(notes.count(bound(1, 3, false, true))), await done(notes.count("five")), await done(notes.getKey(lowerBound(2, true))), await done(notes.getKey(99)), await done(notes.get(lowerBound(2, true))),
    await done(notes.getAllKeys(lowerBound(2))), await done(notes.getAllKeys(null, 2)), await done(notes.getAll(upperBound(2)))];
  const tag = notes.index("by tag"), title = notes.index("by title"), place = notes.index("by place");
  log.indexes = [await done(tag.count()), await done(tag.count("y")), await done(tag.getAllKeys("y")), await done(tag.getKey("x")), await done(tag.get("z")), await done(title.getAllKeys()), await done(title.getAll(bound("a", "c"), 2)),
    await done(place.getAllKeys(bound([1, 1], [1, []]))), await done(place.get([1, 2]))];
  log.cursors = [
    await cursor(tag.openCursor(), (at) => at.continue()), await cursor(tag.openKeyCursor(null, "nextunique"), (at) => at.continue()), await cursor(tag.openCursor(null, "prev"), (at) => at.continue()),
    await cursor(tag.openCursor(null, "prevunique"), (at) => at.continue()), await cursor(notes.openCursor(lowerBound(2)), (at) => at.advance(2)), await cursor(tag.openCursor(), (at) => at.continue(at.key === 5 ? "x" : undefined)),
    await cursor(tag.openCursor(), (at, count) => count === 1 ? at.continuePrimaryKey("y", 2) : at.continue()), await cursor(notes.openKeyCursor(), (at) => at.continue()),
  ];
  log.cursorMistakes = [];
  await cursor(tag.openCursor("y"), (at) => {
    log.cursorMistakes.push(attempt(() => at.continue("a")), attempt(() => at.advance(0)), attempt(() => at.continuePrimaryKey("a", 1)), attempt(() => at.update({ id: 99 })), attempt(() => { at.continue(); at.continue(); }));
  });
  // Changes by cursors, and the indexes after them.
  await cursor(notes.openCursor(), (at) => {
    if (at.key === 1) at.update({ ...at.value, tags: ["new"], title: "changed" });
    if (at.key === 2) at.delete();
    at.continue();
  });
  log.after = [await done(tag.getAllKeys()), await done(title.getAllKeys("changed")), await done(notes.delete(bound(3, 4))), await done(tag.getAllKeys()), await done(notes.getAllKeys())];
  await new Promise((resolve) => { transaction.oncomplete = resolve; });

  // The same with chance, where the answers say whether indexes keep up.
  let seed = 7;
  const random = (end) => { seed = seed * 48271 % 0x7fffffff; return seed % end; };
  transaction = db.transaction("notes", "readwrite");
  const store = transaction.objectStore("notes"), words = ["a", "b", "c", 1, 2, [1], [1, "a"], "aa"];
  const answers = [];
  for (let step = 0; step < 400; step++) {
    const id = random(30), some = () => words[random(words.length)];
    const key = random(3) === 0 ? null : random(2) === 0 ? lowerBound(some(), random(2) === 0) : only(some());
    const from = [store, store.index("by tag"), store.index("by title"), store.index("by place")][random(4)];
    switch (random(9)) {
      case 0: case 1: case 2: answers.push(await done(store.put({ id, title: some(), tags: Array.from({ length: random(4) }, some), place: { x: some(), y: random(2) ? some() : undefined } }))); break;
      case 3: answers.push(await done(store.delete(random(3) ? id : bound(id, id + 3)))); break;
      case 4: answers.push(await done(from.getAllKeys(key, random(5)))); break;
      case 5: answers.push(await done(from.count(key))); break;
      case 6: answers.push(await done(from.getAll(key))); break;
      default: {
        const direction = ["next", "nextunique", "prev", "prevunique"][random(4)], skip = 1 + random(2);
        answers.push(await cursor(from.openCursor(key, direction), (at) => at.advance(skip)));
      }
    }
  }
  log.random = answers;
  await new Promise((resolve) => { transaction.oncomplete = resolve; });
  db.close();

  // An upgrade that indexes what is there, and one that cannot.
  log.upgraded = [];
  let next = await open("notes", 2, (db, transaction, event) => {
    log.upgraded.push(event.oldVersion, event.newVersion);
    transaction.objectStore("counted").createIndex("deep", "deep.id");
    transaction.objectStore("notes").deleteIndex("by tag");
  });
  log.upgraded.push([...next.transaction("notes").objectStore("notes").indexNames], await done(next.transaction("counted").objectStore("counted").index("deep").getAllKeys()), next.version);
  next.close();
  log.upgraded.push(await open("notes", 3, (db, transaction) => {
    const plain = transaction.objectStore("plain");
    plain.put({ same: 1 });
    plain.put({ same: 1 });
    plain.createIndex("same", "same", { unique: true });
  }));
  next = await open("notes");
  log.upgraded.push(next.version, [...next.transaction("plain").objectStore("plain").indexNames]);
  const list = await indexedDB.databases();
  log.databases = list.map(({ name, version }) => [name, version]);
  log.types = [String(next), next.transaction("plain").objectStore("plain") instanceof IDBObjectStore, typeof IDBIndex, typeof DOMStringList];
  window.result = log;
})().catch((error) => { window.result = { ...log, failed: String(error.stack) }; });
`}</script>`;

test("IndexedDB answers as in Chromium", gated, async () => {
  const [expected, seen] = await inBoth(page, result);
  assert.equal(expected.failed, undefined);
  for (const name of Object.keys(expected)) assert.deepEqual(seen[name], expected[name], name);
});
