// SPDX-License-Identifier: MIT

export type Records<K extends object, V> = {
  /** The record of an object that has one. */
  get(key: K): V;
  /** The record of anything, if it has one. */
  find(value: unknown): V | undefined;
  has(value: unknown): boolean;
  /** Gives an object its record, once. */
  set(key: K, record: V): void;
};

/**
 * Records behind objects, as a WeakMap has them, in a private field of each
 * object. A read costs no lookup in a table, and the garbage collector has no
 * table to go through. Script cannot see the field. One made in a realm works
 * for the objects of all others.
 */
export function createRecords<K extends object, V>(): Records<K, V> {
  // A constructor that returns an object has its subclass put its fields there.
  const Given = class { constructor(key: object) { return key; } } as new (key: object) => object;
  class Holder extends Given {
    #record: V;
    constructor(key: K, record: V) {
      super(key);
      this.#record = record;
    }
    static get(key: K): V { return (key as unknown as Holder).#record; }
    static has(value: unknown): boolean {
      return (typeof value === "object" && value !== null || typeof value === "function") && #record in value;
    }
    static find(value: unknown): V | undefined { return Holder.has(value) ? (value as Holder).#record : undefined; }
  }
  return { get: Holder.get, has: Holder.has, find: Holder.find, set(key, record) { new Holder(key, record); } };
}
