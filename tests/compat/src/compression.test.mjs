// SPDX-License-Identifier: MIT
// CompressionStream and DecompressionStream against Chromium's. Each reads
// what the other wrote, whole, damaged and in random chunks.

import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import { ChromiumDriver } from "./chromium-driver.mjs";
import { VelliumDriver } from "./vellium-driver.mjs";

const SEEDS = Number(process.env.VELLIUM_COMPRESSION_SEEDS ?? 120);
const FROM = Number(process.env.VELLIUM_COMPRESSION_FROM ?? 1);

const PAGE = `<!doctype html><script>
  function randomness(seed) { return below => { seed = (Math.imul(seed, 1103515245) + 12345) >>> 0; return (seed >>> 8) % below; }; }
  const base64 = bytes => { let text = ""; for (const byte of bytes) text += String.fromCharCode(byte); return btoa(text); };
  function contents(next) {
    const bytes = new Uint8Array(next(8) ? next(3000) : next(400000)), kinds = [1, 3, 40, 256][next(4)];
    for (let at = 0; at < bytes.length; at++) bytes[at] = next(kinds);
    return bytes;
  }
  function split(bytes, next) {
    const chunks = [], most = [1, 10, 500, 1 << 20][bytes.length > 5000 ? 3 : next(4)];
    for (let at = 0; at < bytes.length;) {
      const end = Math.min(bytes.length, at + next(most + 1)), kind = next(3);
      chunks.push(kind === 0 ? bytes.slice(at, end) : kind === 1 ? bytes.slice(at, end).buffer : new DataView(bytes.buffer, bytes.byteOffset + at, end - at));
      at = end;
    }
    return chunks;
  }
  function damage(bytes, next) {
    const at = next(bytes.length);
    switch (next(5)) {
      case 0: return bytes.slice(0, at);
      case 1: { const more = new Uint8Array(bytes.length + 1 + next(9)); more.set(bytes); return more; }
      case 2: { const flipped = bytes.slice(); flipped[at] ^= 1 << next(8); return flipped; }
      default: return bytes;
    }
  }
  async function pass(stream, chunks) {
    const writer = stream.writable.getWriter(), reader = stream.readable.getReader(), output = [], sizes = [];
    let failed = "";
    const written = (async () => {
      for (const chunk of chunks) await writer.write(chunk);
      await writer.close();
    })().catch(error => { failed += " write " + error.name; });
    try {
      for (let read; !(read = await reader.read()).done;) { output.push(...read.value); sizes.push(read.value.length); }
    } catch (error) { failed += " read " + error.name; }
    await written;
    return { output: new Uint8Array(output), sizes, failed };
  }
  const format = seed => ["gzip", "deflate", "deflate-raw"][seed % 3];
  let result;
  function keep(promise) { result = undefined; promise.then(value => { result = value; }, error => { result = String(error); }); }
  async function compress(seed) {
    const next = randomness(seed);
    return base64((await pass(new CompressionStream(format(seed)), split(contents(next), next))).output);
  }
  async function decompress(seed, text) {
    const next = randomness(seed + 1e6), data = contents(randomness(seed));
    const chunks = split(damage(Uint8Array.from(atob(text), letter => letter.charCodeAt(0)), next), next);
    const { output, sizes, failed } = await pass(new DecompressionStream(format(seed)), chunks);
    // A stream that fails drops what no one has read yet.
    if (failed !== "") return failed;
    return { sizes, same: output.length === data.length && output.every((byte, at) => byte === data[at]), length: output.length };
  }
</script>`;

test("compressed data goes both ways between Chromium and Vellium", {
  skip: process.env.VELLIUM_GPU_TESTS !== "1", timeout: 600_000,
}, async () => {
  const root = fileURLToPath(new URL("../../../", import.meta.url));
  const suffix = process.platform === "win32" ? ".exe" : "";
  const work = fs.mkdtempSync(path.join(os.tmpdir(), "compression-"));
  const drivers = [];
  const call = async (driver, code) => {
    await driver.eval(`keep(${code})`);
    for (;;) {
      const value = await driver.eval("result");
      if (value !== undefined && value !== null) return value;
    }
  };
  try {
    const page = path.join(work, "index.html"), pack = path.join(work, "page.velpak");
    fs.writeFileSync(page, PAGE);
    execFileSync(process.env.VELLIUM_BIN ?? path.join(root, "target/debug/vellium" + suffix),
      ["pack", work, "--html", page, "--out", pack], { timeout: 15_000 });
    drivers.push(await ChromiumDriver.launch({ distDir: work, width: 800, height: 600 }));
    drivers.push(await VelliumDriver.launch({
      binaryPath: process.env.VELLIUM_RUNTIME_BIN ?? path.join(root, "target/debug/vellium-runtime" + suffix),
      args: [pack], width: 800, height: 600, gpuAdapter: process.env.VELLIUM_GPU_ADAPTER, timeoutMs: 60_000,
    }));
    for (let seed = FROM; seed < FROM + SEEDS; seed++) {
      for (const text of await Promise.all(drivers.map(driver => call(driver, `compress(${seed})`)))) {
        const [expected, actual] = await Promise.all(drivers.map(driver => call(driver, `decompress(${seed}, "${text}")`)));
        assert.deepEqual(actual, expected, `VELLIUM_COMPRESSION_FROM=${seed} VELLIUM_COMPRESSION_SEEDS=1`);
      }
    }
  } finally {
    for (const driver of drivers) await driver.close();
    fs.rmSync(work, { recursive: true, force: true });
  }
});
