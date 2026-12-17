// SPDX-License-Identifier: MIT
import test from 'node:test';
import assert from 'node:assert/strict';
import { order, describe, percentile } from '../lib/stats.mjs';
import { buildBlocks, countBlocks, signature } from '../lib/content.mjs';

test('hosts are interleaved ABBA then BAAB and stay balanced', () => {
  assert.equal(order(['A', 'B'], 4).join(''), 'ABBABAAB');
  for (const n of [1, 2, 3, 5]) {
    const seq = order(['A', 'B'], n);
    assert.equal(seq.filter((h) => h === 'A').length, n);
    assert.equal(seq.filter((h) => h === 'B').length, n);
  }
});

test('percentile uses nearest rank', () => {
  assert.equal(percentile([1, 2, 3, 4, 5, 6, 7, 8, 9, 10], 95), 10);
  assert.equal(describe([3, 1, 2]).median, 2);
  assert.equal(describe([]).n, 0);
});

test('seed content is deterministic and has the requested top-level size', () => {
  for (const n of [20, 500, 2001, 10000]) {
    const a = buildBlocks(n);
    assert.equal(a.length, n);
    assert.equal(signature(a), signature(buildBlocks(n)));
  }
  const sig = JSON.parse(signature(buildBlocks(500)));
  assert.ok(sig.equations > 0 && sig.bold > 0 && sig.types.Table > 0 && sig.types.NumberedList > 0);
  assert.ok(countBlocks(buildBlocks(500)) > 500);
});
