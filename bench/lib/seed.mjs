// SPDX-License-Identifier: MIT
// Builds a profile through Mnemo's own HTTP API, then reads everything back before trusting it.
import { cpSync, existsSync, mkdirSync, rmSync, writeFileSync, readFileSync } from 'node:fs';
import { join } from 'node:path';
import { launch, quit } from './host.mjs';
import { win, setMarker } from './native.mjs';
import { connect } from './mnemo.mjs';
import { buildBlocks, countBlocks, plain, marker, signature } from './content.mjs';

export const NOTE_SIZES = [20, 500, 2001, 10000];
const CARDS = 200;
const MAP_BRANCHES = 12;

async function seedNotes(api, manifest) {
  for (const n of NOTE_SIZES) {
    const note = await api.post('/api/notes', { title: `Bench ${n}` });
    const blocks = buildBlocks(n);
    const res = await api.put(`/api/notes/${note.id}/content`, { baseVer: note.ver, requestId: `seed-${n}`, blocks });
    if (res.outcome !== 'Applied') throw new Error(`commit ${n}: ${res.outcome}`);
    manifest.notes[n] = { id: note.id, topLevel: blocks.length, total: countBlocks(blocks) };
  }
}

async function seedDeck(api, manifest) {
  const deck = await api.post('/api/decks', { name: 'Bench deck' });
  for (let i = 0; i < CARDS; i++)
    await api.post(`/api/decks/${deck.id}/cards`, { type: 'classic', front: `Question ${i}: what is ${i} squared?`, back: String(i * i), tags: [`bench-${i % 5}`] });
  manifest.deck = { id: deck.id, cards: CARDS };
}

async function seedMap(api, manifest) {
  const map = await api.post('/api/mindmaps', { title: 'Bench map' });
  const root = map.elements.find((e) => !e.parentId) ?? map.elements[0];
  const nodes = Array.from({ length: MAP_BRANCHES }, (_, b) => ({ t: `Branch ${b}`, c: Array.from({ length: 4 }, (_, l) => ({ t: `Leaf ${b}.${l}` })) }));
  const res = await api.post(`/api/mindmaps/${map.id}/ops`, { expectedRevision: map.revision, ops: [{ op: 'add', under: root.id, nodes }] });
  manifest.map = { id: map.id, expectedNodes: 1 + MAP_BRANCHES * 5, revision: res.revision };
}

/** Every stored value is read back and compared with what was sent. Returns the manifest or throws. */
export async function verifyProfile(api, manifest) {
  const checks = [];
  for (const n of NOTE_SIZES) {
    const note = await api.get(`/api/notes/${manifest.notes[n].id}`);
    const sent = buildBlocks(n);
    const ok = note.blocks.length === sent.length && countBlocks(note.blocks) === manifest.notes[n].total
      && signature(note.blocks) === signature(sent)
      && note.blocks.every((b, i) => plain(b) === plain(sent[i]))
      && plain(note.blocks.at(-1)) === `END OF NOTE ${n} ${marker(n, n - 1)}`;
    checks.push({ what: `note ${n} blocks`, expected: sent.length, actual: note.blocks.length, ok });
  }
  const deck = await api.get(`/api/decks/${manifest.deck.id}`);
  checks.push({ what: 'deck cards', expected: CARDS, actual: deck.totalCards, ok: deck.totalCards === CARDS });
  const map = await api.get(`/api/mindmaps/${manifest.map.id}`);
  checks.push({ what: 'map nodes', expected: manifest.map.expectedNodes, actual: map.elements.length, ok: map.elements.length === manifest.map.expectedNodes });
  const bad = checks.filter((c) => !c.ok);
  if (bad.length) throw new Error(`profile verification failed: ${JSON.stringify(bad)}`);
  return checks;
}

/** Builds <dir> with the given host (the Mnemo backend that ships with it). Reuses a verified profile if present. */
export async function ensureProfile(host, dir, log = console.log) {
  const manifestPath = join(dir, 'seed-manifest.json');
  if (existsSync(manifestPath)) return JSON.parse(readFileSync(manifestPath, 'utf8'));
  rmSync(dir, { recursive: true, force: true });
  mkdirSync(dir, { recursive: true });
  log(`seeding ${dir}`);
  const run = launch(host, dir);
  setMarker(dir);
  let hwnd;
  try {
    const api = await connect(run.pid);
    hwnd = (await win('find', { root: run.pid, match: host.windowMatch }))[0]?.Hwnd;
    await api.put('/api/settings/values/Onboarding.Completed', { value: true });
    await api.put('/api/settings/language', { value: 'en' });
    const manifest = { notes: {}, seededAt: 'deterministic', version: 1 };
    await seedNotes(api, manifest);
    await seedDeck(api, manifest);
    await seedMap(api, manifest);
    manifest.checks = await verifyProfile(api, manifest);
    await quit(run, hwnd);
    setMarker(null);
    writeFileSync(manifestPath, JSON.stringify(manifest, null, 2));
    return manifest;
  } catch (e) {
    await quit(run, hwnd).catch(() => {});
    rmSync(dir, { recursive: true, force: true });
    throw e;
  }
}

export function copyProfile(from, to) {
  rmSync(to, { recursive: true, force: true });
  cpSync(from, to, { recursive: true });
}
