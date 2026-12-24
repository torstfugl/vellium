// SPDX-License-Identifier: MIT
// The time from opening a React page of about 1,500 elements to its first frame
// with content, on the document's thread and without a GPU:
//
//   node crates/vellium-host/tools/measure-first-page.mjs [runs]
//
// It needs the `vellium` CLI and the vellium-host tests of the release profile.

import { execFileSync } from "node:child_process";
import { mkdirSync, rmSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const tools = dirname(fileURLToPath(import.meta.url));
const root = join(tools, "../../..");
const out = join(root, "target/first-page");
const runs = Number(process.argv[2] ?? 12);
const run = (command, args, env = {}) =>
  execFileSync(command, args, { cwd: root, encoding: "utf8", maxBuffer: 64 * 1024 * 1024, stdio: ["ignore", "pipe", "inherit"], env: { ...process.env, ...env } });

mkdirSync(join(out, "web"), { recursive: true });
process.stdout.write(run(process.execPath, [join(tools, "first-page/build.mjs"), join(out, "web")]));
const pack = join(out, "page.velpak");
const exe = process.platform === "win32" ? ".exe" : "";
run(join(root, "target/release", `vellium${exe}`), ["pack", join(out, "web"), "--out", pack]);
const built = run("cargo", ["test", "--release", "-p", "vellium-host", "--lib", "--no-run", "--message-format=json"])
  .split("\n").filter(line => line.startsWith("{")).map(line => JSON.parse(line));
const test = built.find(({ executable, target }) => executable && target.name === "vellium_host").executable;

const cache = join(out, "cache");
rmSync(cache, { recursive: true, force: true });
const results = [];
for (let index = 0; index <= runs; index++) {
  const text = run(test, ["--ignored", "--exact", "document::tests::first_page::first_page_cost", "--nocapture"],
    { VELLIUM_FIRST_PAGE: pack, XDG_CACHE_HOME: cache });
  // The first run fills the code cache.
  if (index > 0) results.push(JSON.parse(/first-page (\{.*\})/.exec(text)[1]));
}
for (const key of ["first", "content", "settled"]) {
  const times = results.map(result => result[key]).sort((a, b) => a - b);
  const at = part => times[Math.floor((times.length - 1) * part)].toFixed(1);
  console.log(`${key} frame: median ${at(0.5)} ms, quartiles ${at(0.25)} to ${at(0.75)}`);
}
