// SPDX-License-Identifier: MIT
// Unit and process-level tests for the `vellium` CLI shim and binary resolution.

import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";

import {
  VelliumBinaryNotFoundError,
  PLATFORM_PACKAGES,
  getPlatformPackage,
  resolveVelliumBinary,
} from "../dist/resolve-bin.js";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const cliEntry = path.resolve(__dirname, "../dist/cli.js");

test("getPlatformPackage maps all six supported os+cpu targets", () => {
  const expected = [
    ["darwin", "arm64", "@vellium/cli-darwin-arm64", "bin/vellium"],
    ["darwin", "x64", "@vellium/cli-darwin-x64", "bin/vellium"],
    ["linux", "x64", "@vellium/cli-linux-x64", "bin/vellium"],
    ["linux", "arm64", "@vellium/cli-linux-arm64", "bin/vellium"],
    ["win32", "x64", "@vellium/cli-win32-x64", "bin/vellium.exe"],
    ["win32", "arm64", "@vellium/cli-win32-arm64", "bin/vellium.exe"],
  ];
  assert.equal(PLATFORM_PACKAGES.length, expected.length);
  for (const [platform, arch, packageName, binRelativePath] of expected) {
    const pkg = getPlatformPackage(platform, arch);
    assert.ok(pkg, `missing target for ${platform}-${arch}`);
    assert.equal(pkg.packageName, packageName);
    assert.equal(pkg.binRelativePath, binRelativePath);
  }
  assert.equal(getPlatformPackage("freebsd", "x64"), null);
});

test("resolveVelliumBinary prefers platform package over VELLIUM_BIN and PATH", () => {
  const resolved = resolveVelliumBinary({
    platform: "darwin",
    arch: "arm64",
    env: { VELLIUM_BIN: "/custom/vellium", PATH: "/usr/local/bin" },
    resolvePackage: (specifier) => {
      assert.equal(specifier, "@vellium/cli-darwin-arm64/bin/vellium");
      return "/node_modules/@vellium/cli-darwin-arm64/bin/vellium";
    },
    existsSync: (p) => p === "/node_modules/@vellium/cli-darwin-arm64/bin/vellium",
    isExecutableFile: () => true,
    realpathSync: (p) => p,
  });
  assert.deepEqual(resolved, {
    binaryPath: "/node_modules/@vellium/cli-darwin-arm64/bin/vellium",
    source: "platform-package",
    packageName: "@vellium/cli-darwin-arm64",
  });
});

test("resolveVelliumBinary falls back to package.json resolution for Windows .exe", () => {
  const resolved = resolveVelliumBinary({
    platform: "win32",
    arch: "x64",
    env: {},
    resolvePackage: (specifier) => {
      if (specifier === "@vellium/cli-win32-x64/package.json") {
        return "C:\\app\\node_modules\\@vellium\\cli-win32-x64\\package.json";
      }
      throw new Error("not directly exported");
    },
    existsSync: (p) => p === "C:\\app\\node_modules\\@vellium\\cli-win32-x64\\bin\\vellium.exe",
    isExecutableFile: () => false,
    realpathSync: (p) => p,
  });
  assert.deepEqual(resolved, {
    binaryPath: "C:\\app\\node_modules\\@vellium\\cli-win32-x64\\bin\\vellium.exe",
    source: "platform-package",
    packageName: "@vellium/cli-win32-x64",
  });
});

test("resolveVelliumBinary falls back to VELLIUM_BIN when platform package is absent", () => {
  const resolved = resolveVelliumBinary({
    platform: "linux",
    arch: "x64",
    env: { VELLIUM_BIN: "/opt/vellium/bin/vellium", PATH: "/usr/bin" },
    resolvePackage: () => {
      throw new Error("MODULE_NOT_FOUND");
    },
    existsSync: (p) => p === "/opt/vellium/bin/vellium",
    isExecutableFile: () => false,
    realpathSync: (p) => p,
  });
  assert.deepEqual(resolved, {
    binaryPath: "/opt/vellium/bin/vellium",
    source: "env",
  });

  assert.throws(
    () =>
      resolveVelliumBinary({
        platform: "linux",
        arch: "x64",
        env: { VELLIUM_BIN: "/does/not/exist/vellium" },
        resolvePackage: () => {
          throw new Error("MODULE_NOT_FOUND");
        },
        existsSync: () => false,
        isExecutableFile: () => false,
        realpathSync: (p) => p,
      }),
    /VELLIUM_BIN is set to "\/does\/not\/exist\/vellium", but that file does not exist/,
  );
});

test("resolveVelliumBinary falls back to PATH and skips self-symlink shim", () => {
  const resolved = resolveVelliumBinary({
    platform: "darwin",
    arch: "arm64",
    env: { PATH: "/proj/node_modules/.bin:/usr/local/bin" },
    currentScriptPath: "/proj/node_modules/@vellium/cli/dist/cli.js",
    resolvePackage: () => {
      throw new Error("MODULE_NOT_FOUND");
    },
    existsSync: () => false,
    isExecutableFile: (p) => p === "/proj/node_modules/.bin/vellium" || p === "/usr/local/bin/vellium",
    realpathSync: (p) =>
      p === "/proj/node_modules/.bin/vellium" ? "/proj/node_modules/@vellium/cli/dist/cli.js" : p,
  });
  assert.deepEqual(resolved, {
    binaryPath: "/usr/local/bin/vellium",
    source: "path",
  });
});

test("resolveVelliumBinary looks for vellium.exe on Windows PATH", () => {
  const resolved = resolveVelliumBinary({
    platform: "win32",
    arch: "arm64",
    env: { Path: "C:\\tools\\vellium;C:\\Windows\\System32" },
    currentScriptPath: "C:\\proj\\node_modules\\vellium\\dist\\cli.js",
    resolvePackage: () => {
      throw new Error("MODULE_NOT_FOUND");
    },
    existsSync: () => false,
    isExecutableFile: (p) => p === "C:\\tools\\vellium\\vellium.exe",
    realpathSync: (p) => p,
  });
  assert.deepEqual(resolved, {
    binaryPath: "C:\\tools\\vellium\\vellium.exe",
    source: "path",
  });
});

test("resolveVelliumBinary reports expected platform package and optional-dep hint when missing", () => {
  assert.throws(
    () =>
      resolveVelliumBinary({
        platform: "linux",
        arch: "x64",
        env: { PATH: "" },
        resolvePackage: () => {
          throw new Error("MODULE_NOT_FOUND");
        },
        existsSync: () => false,
        isExecutableFile: () => false,
        realpathSync: (p) => p,
        isLinuxGlibc: () => false,
      }),
    (err) => {
      assert.ok(err instanceof VelliumBinaryNotFoundError);
      assert.equal(err.expectedPackage, "@vellium/cli-linux-x64");
      assert.match(err.message, /@vellium\/cli-linux-x64/);
      assert.match(err.message, /--omit=optional/);
      assert.match(err.message, /--no-optional/);
      assert.match(err.message, /glibc/);
      return true;
    },
  );
});

test("resolveVelliumBinary explains unsupported platforms", () => {
  assert.throws(
    () =>
      resolveVelliumBinary({
        platform: "freebsd",
        arch: "x64",
        env: { PATH: "" },
        resolvePackage: () => {
          throw new Error("MODULE_NOT_FOUND");
        },
        existsSync: () => false,
        isExecutableFile: () => false,
        realpathSync: (p) => p,
      }),
    (err) => {
      assert.ok(err instanceof VelliumBinaryNotFoundError);
      assert.equal(err.expectedPackage, null);
      assert.match(err.message, /freebsd-x64/);
      assert.match(err.message, /darwin-arm64/);
      return true;
    },
  );
});

test("cli shim forwards arguments, exit codes, and signals from VELLIUM_BIN", { skip: process.platform === "win32" }, () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "vellium-cli-shim-"));
  try {
    const fakeBin = path.join(dir, "fake-vellium");
    fs.writeFileSync(
      fakeBin,
      `#!/bin/sh
if [ "$1" = "--exit" ]; then
  printf "args:%s\\n" "$*"
  exit "$2"
fi
if [ "$1" = "--kill-self" ]; then
  kill -TERM $$
  sleep 2
fi
echo "unexpected"
exit 99
`,
      { mode: 0o755 },
    );

    const okRun = spawnSync(process.execPath, [cliEntry, "--exit", "0"], {
      env: { ...process.env, VELLIUM_BIN: fakeBin },
      encoding: "utf8",
    });
    assert.equal(okRun.status, 0);
    assert.equal(okRun.signal, null);
    assert.match(okRun.stdout, /args:--exit 0/);

    const errRun = spawnSync(process.execPath, [cliEntry, "--exit", "42"], {
      env: { ...process.env, VELLIUM_BIN: fakeBin },
      encoding: "utf8",
    });
    assert.equal(errRun.status, 42);
    assert.equal(errRun.signal, null);

    const sigRun = spawnSync(process.execPath, [cliEntry, "--kill-self"], {
      env: { ...process.env, VELLIUM_BIN: fakeBin },
      encoding: "utf8",
    });
    assert.equal(sigRun.signal, "SIGTERM");
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});
