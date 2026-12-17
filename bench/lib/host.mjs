// SPDX-License-Identifier: MIT
// Starts and stops one host process. Only the PIDs this run started are ever touched.
import { spawn, execFileSync } from 'node:child_process';
import { readFileSync } from 'node:fs';
import { resolve, dirname } from 'node:path';
import { win } from './native.mjs';

export function loadHost(file) {
  const def = JSON.parse(readFileSync(file, 'utf8'));
  for (const key of ['name', 'exe', 'windowMatch']) if (!def[key]) throw new Error(`${file}: "${key}" is required`);
  // Every process name the tree may hold. Anything else means the tree is wrong.
  const processes = new RegExp(`^(${def.processes ?? 'Mnemo\\.Host|msedgewebview2|conhost|typst'})(#|$)`, 'i');
  return { args: [], env: {}, ...def, processes, exe: resolve(dirname(file), def.exe) };
}

const expand = (text, vars) => String(text).replace(/\$\{(\w+)\}/g, (_, k) => vars[k] ?? '');

export function launch(host, dataDir) {
  const vars = { DATA_DIR: dataDir };
  const env = { ...process.env, MNEMO_DATA_DIR: dataDir };
  for (const [k, v] of Object.entries(host.env)) env[k] = expand(v, vars);
  const t0 = performance.timeOrigin + performance.now();
  const child = spawn(host.exe, host.args.map((a) => expand(a, vars)), { env, cwd: dirname(host.exe), stdio: 'ignore', detached: false });
  child.on('error', (e) => { throw e; });
  return { child, pid: child.pid, t0, exited: new Promise((r) => child.once('exit', r)) };
}

export function alive(pid) {
  try { process.kill(pid, 0); return true; } catch { return false; }
}

export async function quit(run, hwnd) {
  if (hwnd) await win('close', { hwnd }).catch(() => {});
  const closed = await Promise.race([run.exited.then(() => true), new Promise((r) => setTimeout(() => r(false), 10000))]);
  if (!closed) {
    // Not taskkill /T, which follows parent IDs that Windows may have given to another process since.
    for (const { pid } of await win('tree', { root: run.pid })) {
      try { execFileSync('taskkill', ['/PID', String(pid), '/F'], { stdio: 'ignore' }); } catch { /* already gone */ }
    }
    await run.exited;
  }
}
