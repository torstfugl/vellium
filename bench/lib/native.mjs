// SPDX-License-Identifier: MIT
// Thin wrapper over the BenchWin helper. Every call is one process and one JSON answer.
import { execFile, execFileSync } from 'node:child_process';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';

const here = dirname(fileURLToPath(import.meta.url));
const nativeDir = join(here, '..', 'native');
const outDir = join(here, '..', '.build', 'native');
const dll = join(outDir, 'BenchWin.dll');

export function buildNative() {
  execFileSync('dotnet', ['build', nativeDir, '-c', 'Release', '-o', outDir, '-nologo', '-v', 'q'], { stdio: ['ignore', 'ignore', 'inherit'] });
}

// The last-input tick seen after our own injections. Any other change means a person used the machine.
const guard = { tick: null };
let marker = null;

/** The run's own profile folder. The helper counts WebView2 processes that name it as part of the launched tree. */
export function setMarker(dir) { marker = dir; }

export function win(verb, opts = {}, { timeout = 120000 } = {}) {
  const args = [dll, verb];
  if (typeof guard.tick === 'number') args.push('--tick', String(guard.tick));
  if (marker) args.push('--marker', marker);
  for (const [k, v] of Object.entries(opts)) if (v !== undefined && v !== null) args.push(`--${k}`, String(v));
  return new Promise((resolve, reject) => {
    execFile('dotnet', args, { timeout, maxBuffer: 64 << 20, windowsHide: true }, (err, stdout) => {
      let json;
      try { json = JSON.parse(stdout.trim().split('\n').pop()); } catch { /* fall through */ }
      if (json?.error) return reject(new Error(`${verb}: ${json.error}`));
      if (err || json === undefined) return reject(new Error(`${verb} failed: ${err?.message ?? stdout}`));
      if (json.tick !== undefined && guard.tick !== undefined) guard.tick = json.tick;
      resolve(json.result !== undefined ? json.result : json);
    });
  });
}

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

/** Blocks until the machine has had no user input for minIdleMs, then arms the abort-on-input guard. */
export async function waitForIdle(minIdleMs, { notBefore, log = console.log } = {}) {
  guard.tick = undefined;
  let announced = false;
  for (;;) {
    if (!notBefore || Date.now() >= notBefore) {
      const { IdleMs, Tick } = await win('idle');
      if (IdleMs >= minIdleMs) { guard.tick = Tick; return; }
      if (!announced) { log(`waiting for ${Math.round(minIdleMs / 60000)} min without user input (idle ${Math.round(IdleMs / 1000)} s)`); announced = true; }
    }
    await sleep(10000);
  }
}

export async function assertQuiet() {
  if (typeof guard.tick !== 'number') return;
  const { Tick } = await win('idle');
  if (Tick !== guard.tick) throw new Error('user input detected, aborting');
}
