// SPDX-License-Identifier: MIT
import { describe } from './stats.mjs';

const MB = 1 / (1 << 20);
const mem = (snap, key, scale = MB) => (r) => r.memory?.[snap]?.total[key] * scale;

const METRICS = [
  ['launch: window visible (ms)', (r) => r.launch.windowVisibleMs],
  ['launch: first non-blank frame (ms)', (r) => r.launch.firstNonBlankMs],
  ['launch: settled frame (ms)', (r) => r.launch.settledMs],
  ...['home', 'note500', 'note500Late', 'note10000', 'note10000Late'].flatMap((s) => [
    [`${s}: private bytes (MB)`, mem(s, 'privateBytes')],
    [`${s}: private working set (MB)`, mem(s, 'privateWorkingSet')],
    [`${s}: commit (MB)`, mem(s, 'commitBytes')],
    [`${s}: GPU dedicated (MB)`, mem(s, 'gpuDedicated')],
    [`${s}: GPU shared (MB)`, mem(s, 'gpuShared')],
    [`${s}: processes`, (r) => r.memory?.[s]?.processCount],
  ]),
  ['idle CPU unfocused (% of one core)', (r) => r.valid.cpuUnfocused && r.cpuUnfocused.percentOfOneCore],
  ['idle CPU focused (% of one core)', (r) => r.valid.cpuFocused && r.cpuFocused.percentOfOneCore],
  ['scroll: distinct frames', (r) => r.scroll?.distinctFrames],
  ['scroll: expected frames at refresh', (r) => r.scroll?.expectedFrames],
  ['scroll: missed frames', (r) => r.scroll?.missedFrames],
  ['scroll: frame gap p95 (ms)', (r) => r.scroll?.gapMsP95],
  ['key to pixel: run median (ms)', (r) => r.valid.latency && describe(r.latency.samplesMs).median],
];

export function summarize(runs, { machine, floor, disk, config, order }) {
  const hosts = [...new Set(runs.map((r) => r.host))];
  const byHost = {};
  for (const h of hosts) {
    const all = runs.filter((r) => r.host === h);
    const ok = all.filter((r) => !r.void);
    byHost[h] = {
      runs: all.length, validRuns: ok.length, voidReasons: all.filter((r) => r.void).map((r) => r.voidReasons),
      metrics: Object.fromEntries(METRICS.map(([name, f]) => [name, describe(ok.map(f).filter((v) => v !== false && v != null))])),
      keyToPixelPooledMs: describe(ok.filter((r) => r.valid.latency).flatMap((r) => r.latency.samplesMs)),
      proofPasses: Object.fromEntries([...new Set(all.flatMap((r) => r.proofs.map((p) => p.name)))].map((n) => [n, `${all.filter((r) => r.proofs.find((p) => p.name === n)?.ok).length}/${all.length}`])),
      disk: disk[h],
    };
  }
  return { label: config.label, machine, floor, config, order, hosts: byHost };
}

const f = (v) => (v == null ? 'n/a' : Math.abs(v) >= 100 ? v.toFixed(0) : v.toFixed(1));

export function markdown(s) {
  const hosts = Object.keys(s.hosts);
  const lines = [`# Benchmark summary`, '', s.label, '', `Machine: ${s.machine.cpu}, ${s.machine.ramGB} GB RAM (${s.machine.freeRamGB} GB free at start), ${s.machine.gpu}, ${s.machine.screen} @ ${s.machine.refreshHz} Hz, ${s.machine.os}`, `Run order: ${s.order.join(' ')}`, '', '| metric | ' + hosts.map((h) => `${h} median | ${h} p95 | ${h} n`).join(' | ') + ' |', '|---|' + hosts.map(() => '---|---|---|').join('')];
  for (const name of Object.keys(s.hosts[hosts[0]].metrics))
    lines.push(`| ${name} | ` + hosts.map((h) => { const m = s.hosts[h].metrics[name]; return `${f(m.median)} | ${f(m.p95)} | ${m.n}`; }).join(' | ') + ' |');
  for (const h of hosts) {
    const k = s.hosts[h].keyToPixelPooledMs;
    lines.push(`| key to pixel, pooled keystrokes (ms) [${h}] | ${f(k.median)} | ${f(k.p95)} | ${k.n} |`);
  }
  const fl = s.floor?.[0];
  lines.push('', `Key to pixel floor (own window that only flips colour): median ${f(fl?.median)} ms, p95 ${f(fl?.p95)} ms, n=${fl?.n}. Latency below the floor plus one refresh interval is not resolvable.`);
  lines.push('', '## Valid runs and proof', '');
  for (const h of hosts) lines.push(`- ${h}: ${s.hosts[h].validRuns}/${s.hosts[h].runs} valid. Proof passes: ${JSON.stringify(s.hosts[h].proofPasses)}`);
  lines.push('', '## On disk', '');
  for (const h of hosts) { const d = s.hosts[h].disk; lines.push(`- ${h}: folder ${(d.folderBytes * MB).toFixed(1)} MB, zip ${(d.zipBytes * MB).toFixed(1)} MB (${d.dir})`); }
  lines.push(`- WebView2 runtime on this machine: ${(s.machine.webview2Bytes * MB).toFixed(0)} MB, version ${s.machine.webview2Version}. Shared with the OS, not part of any host size.`);
  return lines.join('\n') + '\n';
}
