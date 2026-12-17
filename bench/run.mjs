// SPDX-License-Identifier: MIT
// One command: seed, run every host in balanced order, write raw JSON and a summary.
//   node bench/run.mjs [--hosts a.json,b.json] [--runs 5] [--out dir] [--profiles dir] [--label text]
import { readdirSync, mkdirSync, writeFileSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { parseArgs } from 'node:util';
import { loadHost } from './lib/host.mjs';
import { buildNative, win, waitForIdle } from './lib/native.mjs';
import { machineInfo, diskSizes } from './lib/system.mjs';
import { ensureProfile } from './lib/seed.mjs';
import { oneRun } from './lib/runner.mjs';
import { order, describe } from './lib/stats.mjs';
import { summarize, markdown } from './lib/summary.mjs';

const here = dirname(fileURLToPath(import.meta.url));
const { values: o } = parseArgs({ options: {
  hosts: { type: 'string' }, runs: { type: 'string', default: '5' }, out: { type: 'string' }, profiles: { type: 'string' },
  label: { type: 'string', default: '' }, 'seed-host': { type: 'string' }, 'settle-seconds': { type: 'string', default: '10' },
  'idle-seconds': { type: 'string', default: '20' }, 'late-seconds': { type: 'string', default: '90' }, 'min-idle-minutes': { type: 'string', default: '5' },
  'not-before': { type: 'string' }, retries: { type: 'string', default: '2' }, 'no-input-guard': { type: 'boolean', default: false },
} });

const files = o.hosts ? o.hosts.split(',').map((f) => resolve(f))
  : readdirSync(join(here, 'hosts')).filter((f) => f.endsWith('.json') && !f.includes('example')).map((f) => join(here, 'hosts', f));
const hosts = files.map(loadHost);
const stamp = new Date().toISOString().replace(/[:.]/g, '-');
const out = resolve(o.out ?? join(here, 'results', stamp));
const profilesDir = resolve(o.profiles ?? join(here, '.build', 'profiles'));
mkdirSync(out, { recursive: true });
mkdirSync(profilesDir, { recursive: true });

let notBefore;
if (o['not-before']) { const [h, m] = o['not-before'].split(':').map(Number); const d = new Date(); d.setHours(h, m, 0, 0); notBefore = d.getTime(); }
const minIdle = Number(o['min-idle-minutes']) * 60000;
// Every window opening or input step waits here first. The guard then aborts a run if a person touches the machine.
const quietFirst = () => (o['no-input-guard'] ? Promise.resolve() : waitForIdle(minIdle, { notBefore }));

buildNative();
const machine = await machineInfo();
const cfg = { settleMs: Number(o['settle-seconds']) * 1000, idleSeconds: Number(o['idle-seconds']), lateSeconds: Number(o['late-seconds']), hz: machine.refreshHz || 60, label: o.label };
const seedHost = o['seed-host'] ? loadHost(resolve(o['seed-host'])) : hosts[0];
const log = (m) => console.log(`[${new Date().toTimeString().slice(0, 8)}] ${m}`);

await quietFirst();
const profileSrc = join(profilesDir, 'seed');
const manifest = await ensureProfile(seedHost, profileSrc, log);
log(`profile ok: ${manifest.checks.length} read-back checks passed`);

const disk = Object.fromEntries(hosts.map((h) => [h.name, diskSizes(h)]));
const floors = [];
const measureFloor = async () => { await quietFirst(); floors.push((await win('floor', { trials: 40 })).samplesMs); };
await measureFloor();

const seq = order(hosts, Number(o.runs));
const runs = [];
const counts = {};
for (const host of seq) {
  const index = counts[host.name] = (counts[host.name] ?? 0) + 1;
  for (let attempt = 0; attempt <= Number(o.retries); attempt++) {
    await quietFirst();
    log(`run ${host.name} #${index}${attempt ? ` (retry ${attempt})` : ''}`);
    const r = await oneRun({ manifest, host, profileSrc, profilesDir, runDir: join(out, 'runs', `${host.name}-${index}-a${attempt}`), cfg, log });
    r.attempt = attempt;
    writeFileSync(join(out, 'runs', `${host.name}-${index}-a${attempt}`, 'run.json'), JSON.stringify(r, null, 2));
    runs.push(r);
    if (!r.void) break;
  }
}
await measureFloor();

const summary = summarize(runs, { machine, floor: floors.map(describe), disk, config: cfg, order: seq.map((h) => h.name) });
writeFileSync(join(out, 'summary.json'), JSON.stringify(summary, null, 2));
writeFileSync(join(out, 'summary.md'), markdown(summary));
log(`done, ${out}`);
