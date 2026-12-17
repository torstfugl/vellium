// SPDX-License-Identifier: MIT
// Deterministic note content. The same call always yields the same blocks, so two profiles compare.

function rng(seed) {
  let a = seed >>> 0;
  return () => {
    a = (a + 0x6d2b79f5) >>> 0;
    let t = Math.imul(a ^ (a >>> 15), 1 | a);
    t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}

const WORDS = 'alpha beta gamma delta signal vector cluster margin kernel buffer render layout paint frame scroll cursor token stream cache index graph tensor matrix lattice entropy gradient basis orbit field'.split(' ');
const style = (o = {}) => ({ bold: false, italic: false, underline: false, strikethrough: false, code: false, highlight: false, suppressAutoLink: false, ...o });
const text = (t, o) => ({ kind: 'text', text: t, style: style(o) });
const math = (latex) => ({ kind: 'equation', latex, style: style() });
const block = (id, type, spans, payload = { kind: 'empty' }, order = 0, children) => ({ id, type, spans, payload, order, meta: {}, ...(children ? { children } : {}) });

export const marker = (n, i) => `b${String(i).padStart(5, '0')}`;

function words(r, n) {
  return Array.from({ length: n }, () => WORDS[Math.floor(r() * WORDS.length)]).join(' ');
}

function table(id, r, order, rows = 4, cols = 4) {
  const cell = (rr, c) => block(`${id}-r${rr}c${c}`, 'TableCell', [text(rr === 0 ? `H${c}` : words(r, 2))], { kind: 'tableCell', fill: '' }, c);
  const row = (rr) => block(`${id}-r${rr}`, 'TableRow', [text('')], { kind: 'empty' }, rr, Array.from({ length: cols }, (_, c) => cell(rr, c)));
  return block(id, 'Table', [text('')], { kind: 'table', columnWidths: Array(cols).fill(160), headerRows: [true], headerColumns: [], fullWidth: false }, order, Array.from({ length: rows }, (_, rr) => row(rr)));
}

/** n top-level blocks: first is the title heading, last is a sentinel, the rest cycle through the kinds. */
export function buildBlocks(n) {
  const r = rng(n * 7919);
  const id = (i) => `bench-${n}-${i}`;
  const out = [];
  for (let i = 0; i < n; i++) {
    const tag = marker(n, i);
    const o = i;
    if (i === 0) { out.push(block(id(i), 'Heading1', [text(`Bench ${n} blocks ${tag}`)], undefined, o)); continue; }
    if (i === n - 1) { out.push(block(id(i), 'Text', [text(`END OF NOTE ${n} ${tag}`, { bold: true })], undefined, o)); continue; }
    const k = i % 25;
    if (k === 1) out.push(block(id(i), 'Heading2', [text(`Section ${tag} ${words(r, 3)}`)], undefined, o));
    else if (k === 2) out.push(block(id(i), 'Heading3', [text(`Part ${tag} ${words(r, 2)}`)], undefined, o));
    else if (k >= 3 && k <= 5) out.push(block(id(i), 'BulletList', [text(`${tag} ${words(r, 6)}`)], undefined, o));
    else if (k >= 6 && k <= 8) out.push(block(id(i), 'NumberedList', [text(`${tag} ${words(r, 6)}`)], undefined, o));
    else if (k === 9) out.push(block(id(i), 'Checklist', [text(`${tag} ${words(r, 4)}`)], { kind: 'checklist', checked: i % 2 === 0 }, o));
    else if (k === 10) out.push(block(id(i), 'Quote', [text(`${tag} ${words(r, 10)}`, { italic: true })], undefined, o));
    else if (k === 11) out.push(block(id(i), 'Text', [text(`${tag} energy `), math('E = mc^2'), text(' and '), math('\\frac{a}{b} + \\sqrt{x^2+1}'), text(` ${words(r, 4)}`)], undefined, o));
    else if (k === 12 && i % 100 === 12) out.push(table(id(i), r, o));
    else out.push(block(id(i), 'Text', [
      text(`${tag} `), text(words(r, 5), { bold: true }), text(` ${words(r, 6)} `), text(words(r, 2), { italic: true }), text(' '), text(words(r, 2), { code: true }), text(` ${words(r, 8)}`),
    ], undefined, o));
  }
  return out;
}

export const countBlocks = (blocks) => blocks.reduce((s, b) => s + 1 + countBlocks(b.children ?? []), 0);

export function plain(b) {
  return (b.spans ?? []).map((s) => s.text ?? s.latex ?? '').join('');
}

/** Counts that only survive if marks, math and tables were stored, not just the text. */
export function signature(blocks) {
  const sig = { types: {}, bold: 0, italic: 0, code: 0, equations: 0 };
  const walk = (list) => {
    for (const b of list) {
      sig.types[b.type] = (sig.types[b.type] ?? 0) + 1;
      for (const s of b.spans ?? []) {
        if (s.kind === 'equation') sig.equations++;
        if (s.style?.bold) sig.bold++;
        if (s.style?.italic) sig.italic++;
        if (s.style?.code) sig.code++;
      }
      walk(b.children ?? []);
    }
  };
  walk(blocks);
  return JSON.stringify(sig);
}
