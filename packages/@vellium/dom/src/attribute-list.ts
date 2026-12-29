// SPDX-License-Identifier: MIT

type Entry<T> = { readonly key: string; value: T; next: Entry<T> | undefined };

/**
 * The attributes of one element by key, in the order they were added. Most
 * elements have a few, which a linked list finds as fast as a `Map` does in
 * a small part of its memory.
 */
export class AttributeList<T extends { readonly name: string }> {
  #first: Entry<T> | undefined;

  get empty(): boolean { return this.#first === undefined; }

  get(key: string): T | undefined {
    for (let entry = this.#first; entry !== undefined; entry = entry.next) if (entry.key === key) return entry.value;
    return undefined;
  }

  /** The first attribute with a qualified name. */
  named(name: string): T | undefined {
    for (let entry = this.#first; entry !== undefined; entry = entry.next) if (entry.value.name === name) return entry.value;
    return undefined;
  }

  /** Adds an attribute at the end or replaces the value of its key in place. */
  set(key: string, value: T): void {
    let last: Entry<T> | undefined;
    for (let entry = this.#first; entry !== undefined; entry = entry.next) {
      if (entry.key === key) {
        entry.value = value;
        return;
      }
      last = entry;
    }
    const added = { key, value, next: undefined };
    if (last === undefined) this.#first = added;
    else last.next = added;
  }

  delete(key: string): void {
    let previous: Entry<T> | undefined;
    for (let entry = this.#first; entry !== undefined; entry = entry.next) {
      if (entry.key === key) {
        if (previous === undefined) this.#first = entry.next;
        else previous.next = entry.next;
        return;
      }
      previous = entry;
    }
  }

  values(): T[] {
    const values: T[] = [];
    for (let entry = this.#first; entry !== undefined; entry = entry.next) values.push(entry.value);
    return values;
  }
}
