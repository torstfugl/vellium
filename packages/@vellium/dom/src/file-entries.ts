// SPDX-License-Identifier: MIT
// The File and Directory Entries API for what the user drops. As in Chromium, its interfaces are not on the window.

import { listFolder, renewFile } from "./disk.js";
import type { FileInfo } from "./disk.js";
import { DOMException } from "./events.js";
import { diskFile } from "./fetch.js";
import type { DOMFile } from "./file-list.js";
import { webInterfaces } from "./interfaces.js";

type Success<T> = (value: T) => void;
type Failure = ((error: DOMException) => void) | null;
type Flags = { create?: boolean; exclusive?: boolean } | null;
/** What an entry stands for. The root has no file: it holds all that was dropped. */
type Place = { name: string; info: FileInfo | null; parent: Place | null };
export type EntryScope = { File?: unknown; reportError?: unknown };

const token = Symbol("Entry constructor");
const BATCH = 100;

function failure(name: string): DOMException {
  const messages: Record<string, string> = {
    NotFoundError: "A requested file or directory could not be found at the time an operation was processed.",
    TypeMismatchError: "The path supplied exists, but was not an entry of requested type.",
    SecurityError: "It was determined that certain files are unsafe for access within a Web application, or that too many calls " +
      "are being made on file resources.",
    EncodingError: "A URI supplied to the API was malformed, or the resulting Data URL has exceeded the URL length limitations " +
      "for Data URLs.",
    InvalidStateError: "An operation that depends on state cached in an interface object was made but the state had changed " +
      "since it was read from disk.",
  };
  return new DOMException(messages[name], name);
}

function pathOf(place: Place): string[] { return place.parent === null ? [] : [...pathOf(place.parent), place.name]; }

export class DOMFileSystem {
  readonly #name: string;
  readonly #scope: EntryScope;
  readonly #top: Place[];
  readonly #root: Place = { name: "", info: null, parent: null };

  constructor(key: symbol, dropped: readonly FileInfo[], scope: EntryScope, origin: string) {
    if (key !== token) throw new TypeError("Illegal constructor");
    this.#scope = scope;
    this.#top = dropped.map(info => ({ name: info[0], info, parent: this.#root }));
    const id = Array.from({ length: 32 }, () => Math.floor(Math.random() * 16).toString(16).toUpperCase()).join("");
    this.#name = `${origin.replace("://", "_").replace(":", "_")}:Isolated_${id}`;
  }
  get name(): string { return this.#name; }
  get root(): Entry { return this.#entry(this.#root); }

  static dropped(files: readonly FileInfo[], scope: EntryScope, origin: string): (() => Entry)[] {
    const system = new DOMFileSystem(token, files, scope, origin);
    return system.#top.map(place => () => system.#entry(place));
  }

  #entry(place: Place): Entry {
    return place.info === null || place.info[5] ? new DirectoryEntry(token, this, place) : new FileEntry(token, this, place);
  }

  async #children(place: Place): Promise<Place[]> {
    if (place.info === null) return [...this.#top].sort((a, b) => a.name < b.name ? -1 : a.name > b.name ? 1 : 0);
    const children: Place[] = [];
    await listFolder(place.info[4], false, files => {
      for (const info of files) children.push({ name: info[0], info, parent: place });
    });
    return children;
  }

  /** Hands the outcome of some work to a callback, and what the callback throws to the page. */
  static settle<T>(system: DOMFileSystem, work: Promise<T>, success: Success<T> | null | undefined, fail: Failure | undefined): void {
    const call = <V>(callback: ((value: V) => void) | null | undefined, value: V) => {
      try {
        callback?.(value);
      } catch (error) {
        (system.#scope.reportError as ((error: unknown) => void) | undefined)?.(error);
      }
    };
    void work.then(value => call(success, value), error => call(fail, error as DOMException));
  }

  static async list(system: DOMFileSystem, place: Place): Promise<Entry[]> {
    return (await system.#children(place)).map(child => system.#entry(child));
  }

  static async file(system: DOMFileSystem, place: Place): Promise<DOMFile> {
    return diskFile(system.#scope, await renewFile(place.info![4]));
  }

  static async parent(system: DOMFileSystem, place: Place): Promise<Entry> { return system.#entry(place.parent ?? place); }

  /** Finds a path by the names that the host lists, so that none of a script's own gets to it. */
  static async find(system: DOMFileSystem, from: Place, path: string, folder: boolean, flags: Flags | undefined): Promise<Entry> {
    if (flags?.create) throw failure("SecurityError");
    const base = pathOf(from), names = path.startsWith("/") ? [] : [...base];
    for (const name of path.split("/")) {
      if (name === "..") names.pop();
      else if (name !== "" && name !== ".") names.push(name);
    }
    const below = base.every((name, i) => names[i] === name);
    let place = below ? from : system.#root;
    for (const name of below ? names.slice(base.length) : names) {
      if (place.info !== null && !place.info[5]) throw failure("NotFoundError");
      const child = (await system.#children(place)).find(child => child.name === name);
      if (child === undefined) throw failure(place.info === null ? "EncodingError" : "NotFoundError");
      place = child;
    }
    if (folder !== (place.info === null || place.info[5])) throw failure("TypeMismatchError");
    return system.#entry(place);
  }
}

class Entry {
  readonly #system: DOMFileSystem;
  readonly #place: Place;
  constructor(key: symbol, system: DOMFileSystem, place: Place) {
    if (key !== token) throw new TypeError("Illegal constructor");
    this.#system = system;
    this.#place = place;
  }
  static place(entry: Entry): Place { return entry.#place; }
  get isFile(): boolean { return !this.isDirectory; }
  get isDirectory(): boolean { return this.#place.info === null || this.#place.info[5]; }
  get name(): string { return this.#place.name; }
  get fullPath(): string { return "/" + pathOf(this.#place).join("/"); }
  get filesystem(): DOMFileSystem { return this.#system; }
  getParent(success?: Success<Entry> | null, fail?: Failure): void {
    DOMFileSystem.settle(this.#system, DOMFileSystem.parent(this.#system, this.#place), success, fail);
  }
}
export type FileSystemEntry = Entry;

function needCallback(method: string, callback: unknown): void {
  if (typeof callback !== "function") throw new TypeError(`Failed to execute '${method}': The callback provided is not a function.`);
}

class FileEntry extends Entry {
  file(success: Success<DOMFile>, fail?: Failure): void {
    needCallback("file' on 'FileEntry", success);
    DOMFileSystem.settle(this.filesystem, DOMFileSystem.file(this.filesystem, Entry.place(this)), success, fail);
  }
}

class DirectoryEntry extends Entry {
  createReader(): DirectoryReader { return new DirectoryReader(token, this); }
  getFile(path?: string | null, flags?: Flags, success?: Success<Entry> | null, fail?: Failure): void {
    this.#find(path, false, flags, success, fail);
  }
  getDirectory(path?: string | null, flags?: Flags, success?: Success<Entry> | null, fail?: Failure): void {
    this.#find(path, true, flags, success, fail);
  }
  #find(path: string | null | undefined, folder: boolean, flags: Flags | undefined, success: Success<Entry> | null | undefined,
        fail: Failure | undefined): void {
    const found = DOMFileSystem.find(this.filesystem, Entry.place(this), String(path ?? ""), folder, flags);
    DOMFileSystem.settle(this.filesystem, found, success, fail);
  }
}

class DirectoryReader {
  readonly #folder: DirectoryEntry;
  #left: Entry[] | null = null;
  #busy = false;
  #error: unknown = null;
  constructor(key: symbol, folder: DirectoryEntry) {
    if (key !== token) throw new TypeError("Illegal constructor");
    this.#folder = folder;
  }
  readEntries(success: Success<Entry[]>, fail?: Failure): void {
    needCallback("readEntries' on 'DirectoryReader", success);
    DOMFileSystem.settle(this.#folder.filesystem, this.#next(), success, fail);
  }
  async #next(): Promise<Entry[]> {
    if (this.#busy) throw failure("InvalidStateError");
    if (this.#error !== null) throw this.#error;
    this.#busy = true;
    try {
      this.#left ??= await DOMFileSystem.list(this.#folder.filesystem, Entry.place(this.#folder));
      return this.#left.splice(0, BATCH);
    } catch (error) {
      throw this.#error = error;
    } finally {
      this.#busy = false;
    }
  }
}

webInterfaces(DOMFileSystem, Entry, FileEntry, DirectoryEntry, DirectoryReader);
for (const type of [DOMFileSystem, Entry, FileEntry, DirectoryEntry, DirectoryReader]) Reflect.deleteProperty(type.prototype, "constructor");
