// SPDX-License-Identifier: MIT
// One benchmark run: launch a host on a fresh profile copy, drive it with OS input and read pixels.
import { join } from 'node:path';
import { mkdirSync } from 'node:fs';
import { launch, quit } from './host.mjs';
import { win, assertQuiet, setMarker } from './native.mjs';
import { memory } from './system.mjs';
import { copyProfile } from './seed.mjs';
import { sleep, connect } from './mnemo.mjs';
import { plain } from './content.mjs';

// Window and layout are fixed so both hosts get the same clicks. Coordinates are client pixels.
const TYPED = 'zq9x';

export const LAYOUT = {
  client: { w: 1440, h: 900, x: 240, y: 90 },
  sidebarToggle: [21, 20],
  note: { 500: [77, 191], 10000: [85, 253] },
  bodyClick: [780, 491],
  scroll: { at: [780, 450], region: [260, 80, 1100, 700], notches: 60, intervalMs: 25 },
  typing: { click: [900, 491], region: [470, 473, 700, 36], trials: 30 },
};

// OCR confuses O and 0 and drops spaces, so both sides are folded the same way before comparing.
const fold = (t) => t.toLowerCase().replace(/[o]/g, '0').replace(/[il|]/g, '1').replace(/\s+/g, '');

export async function oneRun({ manifest, host, profileSrc, profilesDir, runDir, cfg, log }) {
  mkdirSync(runDir, { recursive: true });
  const dataDir = join(profilesDir, `run-${host.name}-${Date.now()}`);
  copyProfile(profileSrc, dataDir);
  setMarker(dataDir);
  const r = { host: host.name, startedAt: new Date().toISOString(), proofs: [], voidReasons: [], valid: {} };
  const run = launch(host, dataDir);
  let hwnd;
  const shot = async (name, tokens, extra) => {
    const png = join(runDir, `${name}.png`);
    const s = await win('shot', { hwnd, out: png, ocr: 1 });
    const text = fold(s.ocr ?? '');
    const missing = tokens.filter((t) => !text.includes(fold(t)));
    const extraOk = extra ? extra(fold(s.ocr ?? '')) : true;
    const ok = s.foreground && missing.length === 0 && extraOk;
    r.proofs.push({ name, expected: tokens, missing, foreground: s.foreground, nonBlank: s.nonBlank, extraOk, png, ok });
    if (!ok) r.voidReasons.push(`proof ${name} failed`);
  };
  const input = async (verb, opts) => { await win(verb, { hwnd, root: run.pid, ...opts }); };
  const click = async ([x, y], wait = 800) => { await input('click', { x, y }); await sleep(wait); await assertQuiet(); };
  const mem = async (name) => {
    const snap = await memory(run.pid);
    r.memory = { ...r.memory, [name]: snap };
    // A tree that lost its browser, GPU or renderer processes would make the host look far smaller than it is.
    const kinds = snap.processes.map((p) => p.kind);
    if (host.webview2 !== false) for (const need of ['browser', 'gpu-process', 'renderer']) if (!kinds.includes(need)) r.voidReasons.push(`${name}: no WebView2 ${need} process in the tree`);
    const strangers = snap.processes.filter((p) => !host.processes.test(p.name)).map((p) => p.name);
    if (strangers.length) r.voidReasons.push(`${name}: unexpected processes in the tree: ${strangers.slice(0, 5).join(', ')}`);
    if (!snap.total.gpuDedicated && !snap.total.gpuShared) r.voidReasons.push(`${name}: tree shows no GPU memory`);
    await assertQuiet();
  };
  const lateMem = async (name, openedAt) => {
    await sleep(Math.max(0, openedAt + cfg.lateSeconds * 1000 - Date.now()));
    await mem(`${name}Late`);
    r.memory[`${name}Late`].secondsAfterOpen = (Date.now() - openedAt) / 1000;
  };
  try {
    const w = await win('watch', { root: run.pid, match: host.windowMatch, origin: run.t0, timeout: 60000, out: runDir });
    hwnd = w.hwnd;
    r.launch = w;
    if (!w.foregroundAtStart || w.lostForeground > 0) r.voidReasons.push(`target lost foreground ${w.lostForeground} times while timing the launch`);
    if (w.settledMs == null) r.voidReasons.push('window never settled');
    await assertQuiet();
    const c = LAYOUT.client;
    let d = await win('place', { hwnd, x: c.x, y: c.y, w: c.w, h: c.h });
    d = await win('place', { hwnd, x: c.x, y: c.y, w: c.w + (c.w - d.Cw), h: c.h + (c.h - d.Ch) });
    if (d.Cw !== c.w || d.Ch !== c.h) throw new Error(`client area is ${d.Cw}x${d.Ch}, wanted ${c.w}x${c.h}`);
    await sleep(2000);
    if (!(await win('focus', { hwnd })).foreground) throw new Error('could not take foreground');
    await shot('home', ['Recent', 'Bench 500', 'Bench 10000']);
    await sleep(cfg.settleMs);
    await mem('home');

    await click(LAYOUT.sidebarToggle);
    await click(LAYOUT.note[500], 2500);
    const opened500 = Date.now() - 2500;
    await shot('note500', ['Bench 500 blocks', 'b00000', 'b00011']);
    await sleep(cfg.settleMs);
    await mem('note500');

    r.cpuUnfocused = await win('cpu', { hwnd, root: run.pid, seconds: cfg.idleSeconds, unfocused: 1 });
    await assertQuiet();
    r.cpuFocused = await win('cpu', { hwnd, root: run.pid, seconds: cfg.idleSeconds, unfocused: 0 });
    for (const k of ['cpuUnfocused', 'cpuFocused']) r.valid[k] = r[k].focusHeldStartEnd;

    const s = LAYOUT.scroll;
    await input('click', { x: s.at[0], y: s.at[1] });
    r.scroll = await win('wheel', { hwnd, root: run.pid, px: s.at[0], py: s.at[1], rx: s.region[0], ry: s.region[1], rw: s.region[2], rh: s.region[3], notches: s.notches, interval: s.intervalMs, hz: cfg.hz });
    await sleep(1000);
    await shot('scrolled500', [], (t) => Math.max(...[...t.matchAll(/b00(\d{3})/g)].map((m) => Number(m[1])), 0) >= 30);

    // A second reading later on, in case the host releases memory when idle. Elapsed time is recorded with it.
    await lateMem('note500', opened500);

    await click(LAYOUT.note[10000], 3000);
    const opened10000 = Date.now() - 3000;
    await shot('note10000', ['Bench 10000 blocks', 'b00000']);
    await sleep(cfg.settleMs);
    await mem('note10000');
    await lateMem('note10000', opened10000);
    await click(LAYOUT.bodyClick, 500);
    await input('key', { chord: 'ctrl+End' });
    await sleep(3000);
    await shot('end10000', ['END OF NOTE 10000']);

    // The app restores the scroll position of a note it has shown before, so go to the top before looking.
    await click(LAYOUT.note[500], 2500);
    await click(LAYOUT.bodyClick, 500);
    await input('key', { chord: 'ctrl+Home' });
    await sleep(1500);
    await shot('note500again', ['Bench 500 blocks', 'b00000']);
    const t = LAYOUT.typing;
    r.latency = await win('latency', { hwnd, root: run.pid, cx: t.click[0], cy: t.click[1], rx: t.region[0], ry: t.region[1], rw: t.region[2], rh: t.region[3], trials: t.trials }, { timeout: 180000 });
    r.valid.latency = r.latency.samplesMs.length >= t.trials / 2;
    // One real typed string, then the stored note is read back over HTTP once the app has saved it.
    await click(t.click, 500);
    await input('text', { text: TYPED });
    await sleep(4000);
    // OCR misreads the typed string beside the caret, and the stored note below is the stronger proof.
    await shot('afterTyping', ['Bench 500 blocks']);
    const stored = await (await connect(run.pid, 15000)).get(`/api/notes/${manifest.notes[500].id}`);
    r.storedCheck = { expectedTopLevel: manifest.notes[500].topLevel, topLevel: stored.blocks.length, typedFound: stored.blocks.some((b) => plain(b).includes(TYPED)) };
    if (!r.storedCheck.typedFound || r.storedCheck.topLevel !== r.storedCheck.expectedTopLevel) r.voidReasons.push(`stored note does not match: ${JSON.stringify(r.storedCheck)}`);
  } catch (e) {
    r.voidReasons.push(`aborted: ${e.message}`);
    r.aborted = /user input/.test(e.message);
  } finally {
    await quit(run, hwnd).catch(() => {});
  }
  setMarker(null);
  r.void = r.voidReasons.length > 0;
  log(`${host.name}: ${r.void ? 'VOID ' + r.voidReasons.join('; ') : 'ok'}`);
  return r;
}
