// SPDX-License-Identifier: MIT
// Run after cargo build -p vellium-cli and npm run build --workspace packages/vellium.
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";

const fixture = path.dirname(fileURLToPath(import.meta.url));
const root = path.resolve(fixture, "../../..");
const cli = path.join(root, "target/debug", process.platform === "win32" ? "vellium.exe" : "vellium");
const temp = fs.mkdtempSync(path.join(os.tmpdir(), "vellium-types-"));
const pkg = path.join(root, "packages/vellium");
const version = JSON.parse(fs.readFileSync(path.join(pkg, "package.json"), "utf8")).version;

function run(exe, args, cwd, expectedError) {
  const result = spawnSync(exe, args, {
    cwd, env: { ...process.env, VELLIUM_SOURCE_DIR: root }, encoding: "utf8", timeout: 480_000,
  });
  if (result.error) throw result.error;
  if (expectedError) {
    assert.equal(result.status, 1, result.stderr);
    assert.match(result.stderr, expectedError);
  } else {
    assert.equal(result.status, 0, result.stderr + result.stdout);
  }
  return result;
}

function setup(name) {
  const app = path.join(temp, name);
  fs.mkdirSync(path.join(app, "native/src"), { recursive: true });
  fs.mkdirSync(path.join(app, "node_modules/@vellium"), { recursive: true });
  fs.symlinkSync(pkg, path.join(app, "node_modules/@vellium/cli"), process.platform === "win32" ? "junction" : "dir");
  fs.copyFileSync(path.join(fixture, "module.rs"), path.join(app, "native/src/lib.rs"));
  fs.copyFileSync(path.join(fixture, "caller.ts"), path.join(app, "caller.ts"));
  fs.writeFileSync(path.join(app, "package.json"), '{"type":"module"}');
  fs.writeFileSync(path.join(app, "vellium.config.json"), JSON.stringify({
    native: { crate: "native", modules: ["docs"], features: ["editing"], defaultFeatures: false },
  }));
  fs.writeFileSync(path.join(app, "tsconfig.json"), JSON.stringify({
    compilerOptions: { module: "NodeNext", strict: true, noEmit: true, types: [] },
    files: ["caller.ts", "vellium-native.d.ts"],
  }));
  fs.writeFileSync(path.join(app, "native/Cargo.toml"), `[package]
name = "example-bindings"
version = "0.0.0"
edition = "2024"
[features]
default = ["extra"]
extra = []
editing = []
[dependencies]
serde = { version = "1", features = ["derive"] }
serde_json = "1"
vellium-native = "=${version}"
`);
  return app;
}

try {
  const first = setup("first app");
  const second = setup("second app");
  const declaration = path.join(first, "vellium-native.d.ts");
  const alternate = path.join(temp, "output", "bindings.d.ts");
  run(cli, ["types", "--check"], first, /missing native declarations/);
  assert.ok(!fs.existsSync(declaration));
  run(cli, ["types"], first);
  const golden = fs.readFileSync(path.join(fixture, "declarations.golden"), "utf8");
  assert.equal(fs.readFileSync(declaration, "utf8"), golden);
  const old = new Date("2001-01-01T00:00:00Z");
  fs.utimesSync(declaration, old, old);
  run(cli, ["types", "--check"], first);
  run(cli, ["types"], first);
  assert.equal(fs.statSync(declaration).mtimeMs, +old);
  run(process.execPath, [path.join(root, "node_modules/typescript/bin/tsc"), "-p", first], first);
  run(cli, ["types", second, "--config", path.join(second, "vellium.config.json"), "--out", "output/bindings.d.ts"], temp);
  assert.equal(fs.readFileSync(alternate, "utf8"), golden);
  fs.writeFileSync(declaration, "// stale\n");
  fs.utimesSync(declaration, old, old);
  run(cli, ["types", "--check"], first, /stale native declarations/);
  assert.equal(fs.readFileSync(declaration, "utf8"), "// stale\n");
  assert.equal(fs.statSync(declaration).mtimeMs, +old);
  const compiled = fs.readdirSync(path.join(first, "target/vellium-runtime/target"), { recursive: true });
  assert.ok(!compiled.some(file => /^(lib)?(vellium_host|v8)-/.test(path.basename(file))), "helper compiled the host or V8");
  const configFile = path.join(first, "vellium.config.json");
  const config = JSON.parse(fs.readFileSync(configFile, "utf8"));
  config.native.modules.push("hidden");
  fs.writeFileSync(configFile, JSON.stringify(config));
  const collision = run(cli, ["types"], first, /vellium types: ambiguous wire type/);
  for (const detail of [
    '::Page (native module "docs")', '::ImportedPage (native module "hidden")',
    '#[serde(rename = "...")]', "share one Rust type",
  ]) {
    assert.ok(collision.stderr.includes(detail), collision.stderr);
  }
  assert.equal(fs.readFileSync(declaration, "utf8"), "// stale\n");
  console.log("Native declarations match the golden in two projects. Strict TypeScript and check-mode tests passed.");
} finally {
  fs.rmSync(temp, { recursive: true, force: true });
}
