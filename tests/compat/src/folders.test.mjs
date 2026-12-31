// SPDX-License-Identifier: MIT
// Files and folders that the user chooses or drops, against Chromium: which files a page gets and in what order, how it
// reads them, and what it learns when they change.
//
// `VELLIUM_FOLDER_SEEDS=100..200` makes other folders than the usual few.

import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { gated, inBoth } from "./same-page.mjs";

// Without a UTF-8 locale Chromium cannot read names such as "ä b.txt".
if (process.platform === "linux") process.env.LC_ALL ??= "C.UTF-8";

const page = `<!doctype html><meta charset=utf-8><style>body{margin:0}input,div{display:block;box-sizing:border-box;width:300px;height:30px;margin:0}</style>
<input type=file id=folder webkitdirectory><input type=file id=folders webkitdirectory multiple accept=".js"><input type=file id=one><input type=file id=many multiple>
<div id=zone></div><script>
const log = [];
for (const input of document.querySelectorAll("input")) for (const type of ["input", "change", "cancel"]) {
  input.addEventListener(type, event => log.push([input.id, type, event.bubbles, event.composed, input.value, input.webkitEntries.map(entry => entry.fullPath)]));
}
// On Windows Chromium takes some types from the registry, where a program for archives can have put this one.
const known = type => type === "application/x-gzip" ? "application/gzip" : type;
const told = ({ name, size, type, lastModified, webkitRelativePath }) => [name, known(type), webkitRelativePath, lastModified];
const items = ({ items, types, files }) => [types, files.length, [...items].map(item => [item.kind, known(item.type), item.getAsFile() && told(item.getAsFile()), String(item.webkitGetAsEntry())])];
for (const type of ["dragenter", "dragover", "dragleave", "drop"]) document.addEventListener(type, event => {
  // Chromium sends dragover again and again.
  const line = [event.target.id, type, items(event.dataTransfer)];
  if (type !== "dragover" || JSON.stringify(log.at(-1)) !== JSON.stringify(line)) log.push(line);
  if (event.target.id !== "zone") return;
  event.preventDefault();
  if (type === "drop") window.entries = [...event.dataTransfer.items].map(item => item.webkitGetAsEntry());
});
const call = (target, method, ...args) => new Promise((resolve, reject) => target[method](...args, resolve, reject));
const attempt = async work => { try { return await work(); } catch (error) { return error.constructor.name + " " + error.name; } };
async function walk(entry) {
  if (entry.isFile) {
    const file = await call(entry, "file");
    return [[entry.fullPath, told(file), file.size, await file.text()]];
  }
  const reader = entry.createReader(), all = [[entry.fullPath + "/", String(entry), entry.name]];
  for (let batch; (batch = await call(reader, "readEntries")).length;) for (const child of batch) all.push(...await tryWalk(child));
  return all;
}
const tryWalk = entry => walk(entry).catch(error => [[entry.fullPath, error.name]]);
const show = async input => JSON.stringify([log.splice(0), await Promise.all([...input.files].map(async file => [told(file), await attempt(() => file.text())]))]);
</script>`;
const rows = { folder: 15, folders: 45, one: 75, many: 105, zone: 135 };

function randomFolder(root, seed) {
  let state = seed * 7919 + 1;
  const random = limit => (state = state * 48271 % 2147483647) % limit;
  const names = ["a", "B", "ä b", ".hidden", "x.y", "zz", "10", "9"], endings = [".txt", ".js", ".PNG", ".unknown", ".md", ".html", ".json", ".svg", "", ".tar.gz"];
  const all = [root];
  (function fill(folder, depth) {
    fs.mkdirSync(folder);
    for (let i = random(7) + (depth === 0 ? 3 : 0); i > 0; i--) {
      const target = path.join(folder, `${names[random(names.length)]}${i}${endings[random(endings.length)]}`);
      const kind = random(10);
      if (kind < 3 && depth < 4) fill(target, depth + 1);
      else if (kind === 3 && process.platform !== "win32") fs.symlinkSync(random(2) ? all[random(all.length)] : "missing", target);
      else {
        fs.writeFileSync(target, "x".repeat(random(9)));
        const time = 1.6e9 + random(1e8) + random(1000) / 1000;
        fs.utimesSync(target, time, time);
      }
      all.push(target);
    }
  })(root, 0);
  return { all, random };
}

async function settled(driver, script) {
  let last;
  // A folder is listed off the page's thread.
  for (let tries = 0; tries < 40; tries++) {
    const now = await driver.eval(script);
    if (now !== undefined && now === last) return now;
    last = now;
    await new Promise(resolve => setTimeout(resolve, 60));
  }
  throw new Error("the page did not settle");
}

/** What the promise that a script gives comes to. */
async function outcome(driver, script) {
  await driver.eval(`window.answer = undefined; (${script}).then(value => { answer = value; }, error => { answer = "failed: " + error; }); 1`);
  for (let tries = 0; tries < 500; tries++) {
    const answer = await driver.eval("window.answer");
    if (answer !== undefined && answer !== null) {
      try { return JSON.parse(answer); } catch { assert.fail(`${answer} from ${script}`); }
    }
    await new Promise(resolve => setTimeout(resolve, 20));
  }
  throw new Error(`no answer from ${script}`);
}

async function inWork(use) {
  const work = fs.mkdtempSync(path.join(os.tmpdir(), "folders-"));
  try {
    return await use(work);
  } finally {
    fs.rmSync(work, { recursive: true, force: true });
  }
}

const [first, last = first] = (process.env.VELLIUM_FOLDER_SEEDS ?? "1..4").split("..").map(Number);
test("chosen and dropped folders and files are what Chromium makes of them", { ...gated, timeout: 90_000 + (last - first) * 10_000 }, () => inWork(async work => {
  const folders = [];
  for (let seed = first; seed <= last; seed++) folders.push([seed, randomFolder(path.join(work, `tree ${seed}`), seed)]);
  const plans = folders.map(([seed, { all, random }]) => {
    const some = () => {
      const chosen = Array.from({ length: 1 + random(3) }, () => all[random(all.length)]).filter(file => fs.existsSync(file));
      // Two of one name get another name in Chromium's file system, which no user can drop at once.
      return [...new Map(chosen.map(file => [path.basename(file), file])).values()];
    };
    const drops = Array.from({ length: 8 }, (_, i) => [["folder", "folders", "one", "many", "zone"][i % 5], some()]);
    return [seed, all[0], [...drops, ["zone", [all[0]]]].filter(([, files]) => files.length !== 0)];
  });
  const [chromium, vellium] = await inBoth(page, async driver => {
    const results = [];
    for (const [seed, root, drops] of plans) {
      for (const input of ["folder", "folders"]) {
        await driver.chooseFiles(`#${input}`, [root]);
        await settled(driver, "log.length || undefined");
        results.push([`${seed} choose ${input}`, await outcome(driver, `show(${input})`)]);
      }
      for (const [target, files] of drops) {
        await driver.dropFiles(20, rows[target], files);
        const name = `${seed} drop ${files.map(file => path.relative(work, file))} on ${target}`;
        await settled(driver, `log.some(line => ["drop", "dragleave"].includes(line[1])) ? log.length : undefined`);
        if (target === "zone") results.push([name, await outcome(driver, "Promise.all(entries.map(tryWalk)).then(all => JSON.stringify([log.splice(0), all]))")]);
        else results.push([name, await outcome(driver, `show(${target})`)]);
      }
    }
    return results;
  });
  chromium.forEach(([name, expected], index) => assert.deepEqual(vellium[index], [name, expected]));
}));

test("reading a file that is as it was, that changed and that is gone", gated, () => inWork(async work => {
  const read = `(async file => JSON.stringify({
    text: await attempt(() => file.text()), slice: await attempt(() => file.slice(1, 4).text()),
    stream: await attempt(async () => (await file.stream().getReader().read()).value.length),
    reader: await new Promise(resolve => {
      const reader = new FileReader(), events = [];
      for (const type of ["loadstart", "progress", "load", "error", "loadend"]) reader.addEventListener(type, event => {
        events.push([type, event.loaded, event.total]);
        if (type === "loadend") resolve([events, reader.error && reader.error.name, reader.result]);
      });
      reader.readAsDataURL(file);
    }),
    clone: await attempt(() => structuredClone(file).text()), url: await attempt(async () => (await fetch(URL.createObjectURL(file))).text()),
    response: await attempt(() => new Response(file).text()), request: await attempt(() => new Request("/", { method: "POST", body: file }).text()),
    form: await attempt(async () => {
      const form = new FormData();
      form.append("a", file);
      form.append("b", new Blob([file, "!"]));
      return (await new Response(form).text()).replace(/----\\w+/g, "--");
    }),
    bitmap: await attempt(() => createImageBitmap(file)),
    worker: await new Promise(resolve => {
      const code = "onmessage = ({ data }) => data.text().then(postMessage, error => postMessage(error.name))";
      const worker = new Worker(URL.createObjectURL(new Blob([code])));
      worker.onmessage = ({ data }) => resolve(data);
      worker.postMessage(file);
    }),
  }))`;
  const [chromium, vellium] = await inBoth(page, async driver => {
    const results = {};
    for (const [name, change] of [["as it was", () => {}], ["changed", file => fs.writeFileSync(file, "HELLO")], ["gone", file => fs.rmSync(file)]]) {
      const file = path.join(work, `${name}.txt`);
      fs.writeFileSync(file, "hello");
      fs.utimesSync(file, 1.7e9, 1.7e9);
      await driver.chooseFiles("#one", [file]);
      await settled(driver, `one.files.length && one.files[0].name === "${name}.txt" && one.files[0].size`);
      change(file);
      results[name] = await outcome(driver, `${read}(one.files[0])`);
    }
    return results;
  });
  // Chromium counts a file that is gone as empty when a script did not ask for its size before, and takes a file that
  // changed anew into a form.
  delete chromium.changed.form;
  assert.match(vellium.changed.form, /TypeError/);
  delete vellium.changed.form;
  assert.deepEqual(vellium, chromium);
}));

test("the closed inputs have Chromium's size and say the same", gated, () => inWork(async work => {
  const { all: [root] } = randomFolder(path.join(work, "tree"), 3);
  const boxes = `JSON.stringify(["folder", "folders", "one"].map(id => {
    const input = document.getElementById(id);
    input.style.cssText = "display:inline-block;width:auto;height:auto;font:16px 'Liberation Sans'";
    const { width, height } = input.getBoundingClientRect();
    return [width, height, input.validity.valid, input.webkitdirectory, input.outerHTML.includes("webkitdirectory")];
  }))`;
  const [chromium, vellium] = await inBoth(page, async driver => {
    const before = await driver.eval(boxes);
    await driver.chooseFiles("#folder", [root]);
    await settled(driver, "folder.files.length || undefined");
    return [before, await driver.eval(boxes), await driver.eval("folder.files.length")];
  });
  assert.deepEqual(vellium, chromium);
}));
