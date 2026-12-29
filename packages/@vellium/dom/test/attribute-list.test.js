// SPDX-License-Identifier: MIT

import assert from "node:assert/strict";
import test from "node:test";
import { AttributeList } from "../dist/attribute-list.js";

/** A repeatable source of numbers below `limit`. */
function numbers(seed) {
  let state = seed;
  return limit => {
    state = Math.imul(state ^ state >>> 15, 0x2c1b3c6d) + 0x9e3779b9 | 0;
    return (state >>> 8) % limit;
  };
}

test("a list of attributes behaves like a map", () => {
  for (let seed = 1; seed < 200; seed++) {
    const next = numbers(seed);
    const list = new AttributeList();
    const map = new Map();
    for (let step = 0; step < 40; step++) {
      const key = `key ${next(6)}`;
      if (next(3) === 0) {
        list.delete(key);
        map.delete(key);
      } else {
        const value = { name: `name ${next(4)}`, step };
        list.set(key, value);
        map.set(key, value);
      }
      const name = `name ${next(4)}`;
      assert.equal(list.get(key), map.get(key));
      assert.equal(list.empty, map.size === 0);
      assert.deepEqual(list.values(), [...map.values()]);
      assert.equal(list.named(name), [...map.values()].find(value => value.name === name));
    }
  }
});
