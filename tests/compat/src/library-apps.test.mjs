// SPDX-License-Identifier: MIT
// The library app registry loads one module per app and rejects malformed ones.

import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { LIBRARY_APPS, loadLibraryApps, validateLibraryApp } from "./library-apps.mjs";
import { comparePages } from "./scripts/page-state.mjs";

function fixtureRoot() {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), "vellium-library-apps-"));
  fs.mkdirSync(path.join(root, "apps/lib-demo"), { recursive: true });
  fs.writeFileSync(path.join(root, "apps/lib-demo/package.json"), "{}");
  fs.mkdirSync(path.join(root, "library"));
  return root;
}

test("loads registration modules keyed by name, skipping test files", async () => {
  const root = fixtureRoot();
  try {
    fs.writeFileSync(
      path.join(root, "library/lib-demo.mjs"),
      `export default { name: "lib-demo", dir: "apps/lib-demo", libraries: ["demo"], script: async () => ({}) };\n`,
    );
    fs.writeFileSync(path.join(root, "library/lib-demo.test.mjs"), "throw new Error('not loaded');\n");
    const apps = await loadLibraryApps(path.join(root, "library"), root);
    assert.deepEqual(Object.keys(apps), ["lib-demo"]);
    assert.deepEqual(apps["lib-demo"].libraries, ["demo"]);
  } finally {
    fs.rmSync(root, { recursive: true, force: true });
  }
});

test("rejects a name that does not match the file, a missing app and a bad viewport", () => {
  const root = fixtureRoot();
  try {
    const good = { name: "lib-demo", dir: "apps/lib-demo", libraries: ["demo"], script: () => {} };
    validateLibraryApp(good, "lib-demo.mjs", root);
    assert.throws(() => validateLibraryApp(good, "lib-other.mjs", root), /name must be "lib-other"/);
    assert.throws(
      () => validateLibraryApp({ ...good, dir: "apps/missing" }, "lib-demo.mjs", root),
      /apps\/missing\/package.json does not exist/,
    );
    assert.throws(() => validateLibraryApp({ ...good, libraries: [] }, "lib-demo.mjs", root), /libraries/);
    validateLibraryApp({ ...good, compareState: () => {} }, "lib-demo.mjs", root);
    assert.throws(() => validateLibraryApp({ ...good, compareState: true }, "lib-demo.mjs", root), /compareState/);
    assert.throws(() => validateLibraryApp({ ...good, width: 0 }, "lib-demo.mjs", root), /width/);
    validateLibraryApp({ ...good, screenshotsReportOnly: "Text rounding differs (issue 12)." }, "lib-demo.mjs", root);
    assert.throws(
      () => validateLibraryApp({ ...good, screenshotsReportOnly: " " }, "lib-demo.mjs", root),
      /screenshotsReportOnly must say why/,
    );
  } finally {
    fs.rmSync(root, { recursive: true, force: true });
  }
});

test("every registered library app is valid", () => {
  for (const [name, app] of Object.entries(LIBRARY_APPS)) {
    validateLibraryApp(app, `${name}.mjs`);
  }
});

test("a page that differs by parts of a pixel is the same, and one with other text or focus is not", () => {
  const page = { page: ['p x="1.004" [0 0 10.5 20]', " b [0 0 5 5] \"hi\""], focus: "p 0", selection: null, selected: "", scroll: [0, 0] };
  const same = { ...page, page: ['p x="1.01" [0 0.5 10.2 20]', page.page[1]] };
  comparePages(same, page);
  for (const other of [
    { ...page, page: ['p x="1.2" [0 0 10.5 20]', page.page[1]] },
    { ...page, page: ['p x="1.004" [0 0 12 20]', page.page[1]] },
    { ...page, page: [page.page[0], " b [0 0 5 5] \"ho\""] },
    { ...page, page: page.page.slice(1) },
    { ...page, focus: "b 0" },
  ]) assert.throws(() => comparePages(other, page), /differences/);
});
