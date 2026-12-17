// SPDX-License-Identifier: MIT
// Memory counters, machine facts and on-disk sizes.
import { execFile, execFileSync } from 'node:child_process';
import { statSync, readdirSync, rmSync, mkdtempSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { win } from './native.mjs';

const ps = join(dirname(fileURLToPath(import.meta.url)), '..', 'ps');
const powershell = (file, args = []) => new Promise((resolve, reject) =>
  execFile('powershell', ['-NoProfile', '-File', join(ps, file), ...args], { maxBuffer: 32 << 20, timeout: 120000 }, (e, out) => (e ? reject(e) : resolve(JSON.parse(out)))));

export const machineInfo = () => powershell('machine.ps1');

const SUM = ['privateBytes', 'commitBytes', 'privateWorkingSet', 'gpuDedicated', 'gpuShared'];

/** Every process in the launched tree, including its own WebView2 children and no one else's. */
export async function memory(rootPid) {
  const tree = await win('tree', { root: rootPid, cmd: 1 });
  const rows = await powershell('counters.ps1', ['-Pids', tree.map((p) => p.pid).join(',')]);
  const kind = (p) => (/^msedgewebview2/i.test(p.exe) ? (p.cmd.match(/--type=([\w-]+)/)?.[1] ?? 'browser') : 'host');
  const kinds = new Map(tree.map((p) => [p.pid, kind(p)]));
  const processes = (Array.isArray(rows) ? rows : [rows]).map((r) => ({ ...r, kind: kinds.get(r.pid) }));
  const total = Object.fromEntries(SUM.map((k) => [k, processes.reduce((s, r) => s + r[k], 0)]));
  return { total, processCount: processes.length, processes };
}

export function folderBytes(dir) {
  let sum = 0;
  for (const e of readdirSync(dir, { withFileTypes: true })) {
    const p = join(dir, e.name);
    sum += e.isDirectory() ? folderBytes(p) : statSync(p).size;
  }
  return sum;
}

/** Deflate zip made with the OS tar, so the number is what a user would download. */
export function zipBytes(dir) {
  const tmp = mkdtempSync(join(tmpdir(), 'bench-zip-'));
  const zip = join(tmp, 'host.zip');
  try {
    execFileSync(join(process.env.SystemRoot, 'System32', 'tar.exe'), ['-a', '-c', '-f', zip, '-C', dir, '.'], { stdio: 'ignore' });
    return statSync(zip).size;
  } finally { rmSync(tmp, { recursive: true, force: true }); }
}

export function diskSizes(host) {
  const dir = host.installDir ?? dirname(host.exe);
  return { dir, folderBytes: folderBytes(dir), zipBytes: zipBytes(dir) };
}
