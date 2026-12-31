// SPDX-License-Identifier: MIT

import { DOMStringList } from "./collections.js";
import { reflectedEvent } from "./document.js";
import { dispatchTrustedEvent, DOMException, Event, EventTarget } from "./events.js";
import { webInterfaces } from "./interfaces.js";
import { bufferBytes } from "./web-crypto.js";

type Key = number | string | Date | ArrayBuffer | Key[];
type Entries = [Key, unknown][];
type KeyPath = string | string[] | null;
type IndexSchema = { keyPath: string | string[]; unique: boolean; multiEntry: boolean };
/** What a store is, when it is more than a list of values by keys that the page gives. */
type StoreSchema = { keyPath: KeyPath; autoIncrement: boolean; next: number; indexes: Map<string, IndexSchema> };
/** As it is stored. `name` and `schemas` came later, so old files lack them. */
type Database = { version: number; stores: Map<string, Entries>; name?: string; schemas?: Map<string, StoreSchema> };
/** What a store or an index has for a key. For an index the last is the key in the store. */
type Row = readonly [key: Key, value: unknown, primary?: Key];
const primaryOf = (row: Row): Key => row[2] ?? row[0];
type Snapshot = { revision: number; database: Database | null; persistent: boolean };
type Mode = "readonly" | "readwrite" | "versionchange";
type DatabaseJob = { start(done: () => void): void; finishOnShutdown?(): void };
type Host = {
  cloneMessage<T>(data: T): T;
  serializeValue(data: unknown): Uint8Array;
  deserializeValue<T>(data: Uint8Array): T;
  idbWatch?(listener: (kind: string, name: string, id: number, version: number | null) => void): void;
  idbCoordinate?(action: string, name: string, id: number, version?: number | null): boolean;
  /** What each database holds, or null where nothing is kept for longer than the page. */
  idbAll(): Uint8Array[] | null;
  idbRead(name: string): [number, Uint8Array | null] | null;
  idbCommit(name: string, revision: number, data: Uint8Array | null, transaction?: number): boolean;
  idbPending?(transaction: number, entries?: number, pendingClears?: number): void;
  idbShutdownTimeRemaining(): boolean;
  postTask(callback: () => void, afterMicrotasks?: () => void): void;
};

function error(name: string, message: string): DOMException { return new DOMException(message, name); }

function normalizeKey(value: unknown, ancestors = new Set<unknown>()): Key {
  if (typeof value === "string" || typeof value === "number" && !Number.isNaN(value)) return value;
  if (value instanceof Date && Number.isFinite(value.getTime())) return new Date(value.getTime());
  if (value instanceof ArrayBuffer || ArrayBuffer.isView(value)) {
    try { return new Uint8Array(bufferBytes(value)).buffer; } catch { /* detached or shared input */ }
  }
  if (Array.isArray(value) && !ancestors.has(value)) {
    ancestors.add(value);
    const pair = Array.from(value, item => normalizeKey(item, ancestors));
    ancestors.delete(value);
    return pair;
  }
  throw error("DataError", "Invalid IndexedDB key");
}

function order(value: Key): number {
  if (typeof value === "number") return 0;
  if (value instanceof Date) return 1;
  if (typeof value === "string") return 2;
  if (value instanceof ArrayBuffer) return 3;
  return 4;
}

function compare<T extends number | string>(a: T, b: T): number { return a === b ? 0 : a < b ? -1 : 1; }

function compareLists<T>(a: ArrayLike<T>, b: ArrayLike<T>, item: (a: T, b: T) => number): number {
  for (let i = 0; i < Math.min(a.length, b.length); i++) {
    const result = item(a[i], b[i]);
    if (result !== 0) return result;
  }
  return compare(a.length, b.length);
}

function compareKeys(a: Key, b: Key): number {
  const priority = order(a) - order(b);
  if (priority !== 0) return Math.sign(priority);
  if (typeof a === "number" || typeof a === "string") return compare(a, b as typeof a);
  if (a instanceof Date) return compare(a.getTime(), (b as Date).getTime());
  if (a instanceof ArrayBuffer) return compareLists(new Uint8Array(a), new Uint8Array(b as ArrayBuffer), compare);
  return compareLists(a, b as Key[], compareKeys);
}

function insertionPoint(entries: readonly (readonly [Key, ...unknown[]])[], key: Key): number {
  let low = 0, high = entries.length;
  while (low < high) {
    const middle = low + ((high - low) >> 1);
    if (compareKeys(entries[middle][0], key) < 0) low = middle + 1;
    else high = middle;
  }
  return low;
}

/** Compares an entry of an index with a key in it and one in its store. */
function compareRows(row: Row, key: Key, primary: Key | undefined): number {
  return compareKeys(row[0], key) || (primary === undefined ? 0 : compareKeys(primaryOf(row), primary));
}
/** The first row that is not before a key, or with `after` the first past it. */
function rowIndex(rows: readonly Row[], key: Key, primary: Key | undefined, after: boolean): number {
  let low = 0, high = rows.length;
  while (low < high) {
    const middle = low + ((high - low) >> 1);
    const order = compareRows(rows[middle], key, primary);
    if (order < 0 || after && order === 0) low = middle + 1;
    else high = middle;
  }
  return low;
}

/** What a key path finds in a value, or undefined. */
function atPath(value: unknown, path: string | string[]): unknown {
  if (Array.isArray(path)) {
    const found = path.map(each => atPath(value, each));
    return found.includes(undefined) ? undefined : found;
  }
  if (path === "") return value;
  for (const name of path.split(".")) {
    if (value === null || value === undefined) return undefined;
    // The length of a text and what blobs say of themselves count too.
    if (typeof value !== "object" && !(typeof value === "string" && name === "length")) return undefined;
    value = (value as Record<string, unknown>)[name];
  }
  return value;
}
function keyAt(value: unknown, path: string | string[]): Key | undefined {
  const found = atPath(value, path);
  return found === undefined ? undefined : normalizeKey(found);
}
function checkPath(path: unknown): string | string[] {
  const name = /^(?:[\p{ID_Start}$_][\p{ID_Continue}$\u200c\u200d]*(?:\.[\p{ID_Start}$_][\p{ID_Continue}$\u200c\u200d]*)*)?$/u;
  const paths = Array.isArray(path) ? path.map(String) : String(path);
  if (Array.isArray(paths) ? paths.length === 0 || !paths.every(each => name.test(each)) : !name.test(paths)) {
    throw error("SyntaxError", "The keyPath argument contains an invalid key path.");
  }
  return paths;
}
/** Puts a generated key where the key path says, making the objects on the way. */
function inject(value: unknown, path: string, key: Key): void {
  const names = path.split("."), last = names.pop()!;
  let target = value as Record<string, unknown>;
  for (const name of names) target = (target[name] ??= {}) as Record<string, unknown>;
  target[last] = key;
}
function canInject(value: unknown, path: string): boolean {
  const names = path.split(".").slice(0, -1);
  for (const name of names) {
    if (typeof value !== "object" || value === null) return false;
    if (!Object.hasOwn(value, name)) return true;
    value = (value as Record<string, unknown>)[name];
  }
  return typeof value === "object" && value !== null;
}

const rangeToken = Symbol("IDBKeyRange constructor");
export class IDBKeyRange {
  readonly #bounds: [lower: Key | undefined, upper: Key | undefined, lowerOpen: boolean, upperOpen: boolean];
  constructor(secret: symbol, ...bounds: [Key | undefined, Key | undefined, boolean, boolean]) {
    if (secret !== rangeToken) throw new TypeError("Illegal constructor");
    this.#bounds = bounds;
  }
  get lower(): Key | undefined { return this.#bounds[0]; }
  get upper(): Key | undefined { return this.#bounds[1]; }
  get lowerOpen(): boolean { return this.#bounds[2]; }
  get upperOpen(): boolean { return this.#bounds[3]; }
  static only(value: unknown): IDBKeyRange {
    const key = normalizeKey(value);
    return new IDBKeyRange(rangeToken, key, key, false, false);
  }
  static lowerBound(lower: unknown, open = false): IDBKeyRange { return new IDBKeyRange(rangeToken, normalizeKey(lower), undefined, Boolean(open), true); }
  static upperBound(upper: unknown, open = false): IDBKeyRange { return new IDBKeyRange(rangeToken, undefined, normalizeKey(upper), true, Boolean(open)); }
  static bound(lower: unknown, upper: unknown, lowerOpen = false, upperOpen = false): IDBKeyRange {
    const low = normalizeKey(lower), high = normalizeKey(upper), order = compareKeys(low, high);
    if (order > 0) throw error("DataError", "The lower key is greater than the upper key.");
    if (order === 0 && (lowerOpen || upperOpen)) throw error("DataError", "The lower key and upper key are equal and one of the bounds is open.");
    return new IDBKeyRange(rangeToken, low, high, Boolean(lowerOpen), Boolean(upperOpen));
  }
  includes(value: unknown): boolean {
    const key = normalizeKey(value), [lower, upper, lowerOpen, upperOpen] = this.#bounds;
    const above = lower === undefined ? 1 : compareKeys(key, lower), below = upper === undefined ? -1 : compareKeys(key, upper);
    return (above > 0 || above === 0 && !lowerOpen) && (below < 0 || below === 0 && !upperOpen);
  }
}
webInterfaces(IDBKeyRange);

/** The range that a query is, where nothing stands for everything. */
function rangeOf(query: unknown): IDBKeyRange | null {
  return query === undefined || query === null ? null : query instanceof IDBKeyRange ? query : IDBKeyRange.only(query);
}
/** From where to where a range goes in sorted rows. */
function spanOf(rows: readonly Row[], range: IDBKeyRange | null): [start: number, end: number] {
  const start = range?.lower === undefined ? 0 : rowIndex(rows, range.lower, undefined, range.lowerOpen);
  return [start, range?.upper === undefined ? rows.length : Math.max(start, rowIndex(rows, range.upper, undefined, !range.upperOpen))];
}

function needsQuery(given: IArguments): void {
  if (given.length === 0) throw new TypeError("1 argument required, but only 0 present.");
}

/** A store as an operation finds it, with its indexes once something asked for them. */
class Table {
  #sorted = new Map<string, Row[]>();
  constructor(readonly entries: Entries, readonly schema: StoreSchema) {}

  #keysIn(index: IndexSchema, value: unknown): Key[] {
    let found: unknown;
    try {
      found = atPath(value, index.keyPath);
      if (index.multiEntry && Array.isArray(found)) {
        // Of a list only what can be a key counts, and each but once.
        const keys: Key[] = [];
        for (const item of found) {
          try {
            const key = normalizeKey(item);
            if (!keys.some(other => compareKeys(other, key) === 0)) keys.push(key);
          } catch { /* Not a key. */ }
        }
        return keys;
      }
      return found === undefined ? [] : [normalizeKey(found)];
    } catch { return []; }
  }
  /** The rows of an index, or those of the store without a name. */
  rows(index?: string): readonly Row[] {
    if (index === undefined) return this.entries;
    const schema = this.schema.indexes.get(index);
    if (schema === undefined) throw error("NotFoundError", "The index no longer exists");
    let rows = this.#sorted.get(index);
    if (rows === undefined) {
      rows = this.entries.flatMap(([primary, value]) => this.#keysIn(schema, value).map((key): Row => [key, value, primary]));
      this.#sorted.set(index, rows.sort((a, b) => compareRows(a, b[0], primaryOf(b))));
    }
    return rows;
  }
  /** Whether two values have one key in an index that wants only one. */
  hasDuplicates(index: string): boolean {
    const rows = this.rows(index);
    return rows.some((row, at) => at > 0 && compareKeys(rows[at - 1][0], row[0]) === 0);
  }
  find(key: Key): number | undefined {
    const at = insertionPoint(this.entries, key);
    return at < this.entries.length && compareKeys(this.entries[at][0], key) === 0 ? at : undefined;
  }
  put(key: Key, value: unknown, replace: boolean): void {
    const old = this.find(key);
    if (old !== undefined && !replace) throw error("ConstraintError", "Key already exists in the object store.");
    for (const [name, schema] of this.schema.indexes) {
      if (!schema.unique) continue;
      const rows = this.rows(name);
      for (const each of this.#keysIn(schema, value)) {
        const at = rowIndex(rows, each, undefined, false);
        if (at < rows.length && compareKeys(rows[at][0], each) === 0 && compareKeys(primaryOf(rows[at]), key) !== 0) {
          throw error("ConstraintError", `Unable to add key to index '${name}': at least one key does not satisfy the uniqueness requirements.`);
        }
      }
    }
    if (old !== undefined) this.remove(old, old + 1);
    this.entries.splice(insertionPoint(this.entries, key), 0, [key, value]);
    for (const [name, rows] of this.#sorted) {
      for (const each of this.#keysIn(this.schema.indexes.get(name)!, value)) rows.splice(rowIndex(rows, each, key, false), 0, [each, value, key]);
    }
  }
  remove(start: number, end: number): void {
    const gone = this.entries.splice(start, end - start);
    if (gone.length > 32) this.#sorted.clear();
    for (const [name, rows] of this.#sorted) {
      for (const [primary, value] of gone) {
        for (const each of this.#keysIn(this.schema.indexes.get(name)!, value)) rows.splice(rowIndex(rows, each, primary, false), 1);
      }
    }
  }
  forget(index: string): void { this.#sorted.delete(index); }
}
const plainStore = (): StoreSchema => ({ keyPath: null, autoIncrement: false, next: 1, indexes: new Map() });

class IDBVersionChangeEvent extends Event {
  readonly oldVersion: number;
  readonly newVersion: number | null;
  constructor(type: string, options: { oldVersion?: number; newVersion?: number | null } = {}) {
    super(type);
    this.oldVersion = Number(options.oldVersion ?? 0);
    this.newVersion = options.newVersion == null ? null : Number(options.newVersion);
  }
}

export function installIndexedDB(global: Record<PropertyKey, unknown>, host: Host): () => void {
  const jobs = new Map<string, DatabaseJob[]>();
  const volatile = new Map<string, [number, Uint8Array | null]>();
  const token = Symbol("IndexedDB constructor");
  const waiting = new Map<string, () => void>();
  const upgrades = new Map<string, {blocked: () => void; proceed: () => void}>();
  const connections = new Map<number, IDBDatabase>();
  let nextConnection = 0;
  let nextTransaction = 0;
  const connected = Symbol("register connection");
  host.idbWatch?.((kind, name, id, version) => {
    if (kind === "grant") {
      const key = id + name;
      const resume = waiting.get(key);
      waiting.delete(key);
      resume?.();
    } else if (kind === "versionchange") {
      const db = connections.get(id);
      if (db) dispatchTrustedEvent(db, new IDBVersionChangeEvent(kind, { oldVersion: db.version, newVersion: version }));
      host.idbCoordinate!("ack", name, id);
    } else if (kind === "blocked") upgrades.get(name)?.blocked();
    else if (kind === "proceed") {
      const upgrade = upgrades.get(name);
      upgrades.delete(name);
      upgrade?.proceed();
    }
  });
  function waitForConnections(name: string, request: IDBOpenDBRequest, old: number, next: number | null, proceed: () => void) {
    if (!host.idbCoordinate || host.idbCoordinate("upgrade", name, 0, next)) return false;
    upgrades.set(name, { proceed, blocked: () => dispatchTrustedEvent(request,
      new IDBVersionChangeEvent("blocked", {oldVersion: old, newVersion: next})) });
    return true;
  }
  function schedule(name: string, job: DatabaseJob, lane = 0): void {
    const key = lane + name;
    const queue = jobs.get(key) ?? [];
    jobs.set(key, queue);
    queue.push(job);
    if (queue.length !== 1) return;
    const start = () => {
      if (host.idbCoordinate && !host.idbCoordinate("acquire", name, lane)) waiting.set(key, () => queue[0].start(done));
      else queue[0].start(done);
    };
    const done = () => {
      host.idbCoordinate?.("release", name, lane);
      queue.shift();
      if (queue.length) host.postTask(start);
      else jobs.delete(key);
    };
    host.postTask(start);
  }
  function read(name: string): Snapshot {
    const disk = host.idbRead(name);
    const [revision, bytes] = disk ?? volatile.get(name) ?? [0, null];
    const database = bytes === null ? null : host.deserializeValue<Database>(bytes);
    if (bytes !== null && !(database?.stores instanceof Map)) throw error("UnknownError", "Invalid IndexedDB data");
    return { revision, database, persistent: disk !== null };
  }
  function persist(name: string, { revision, persistent }: Snapshot, database: Database | null, transaction?: number): void {
    const bytes = database === null ? null : host.serializeValue({ ...database, name });
    if (!persistent) volatile.set(name, [revision + 1, bytes]);
    else if (!host.idbCommit(name, revision, bytes, transaction)) throw error("AbortError", "IndexedDB changed in another document");
  }

  const setResult = Symbol("IDBRequest result");
  const setError = Symbol("IDBRequest error");
  const setPending = Symbol("IDBRequest pending");
  class IDBRequest extends EventTarget {
    #ready = false;
    #result: unknown;
    #error: DOMException | null = null;
    constructor(secret: typeof token, readonly source: IDBObjectStore | IDBIndex | IDBCursor | null = null, readonly transaction: IDBTransaction | null = null) {
      if (secret !== token) throw new TypeError("Illegal constructor");
      super();
    }
    get readyState(): "pending" | "done" { return this.#ready ? "done" : "pending"; }
    get result(): unknown {
      if (!this.#ready) throw error("InvalidStateError", "IndexedDB request is pending");
      return this.#result;
    }
    get error(): DOMException | null {
      if (!this.#ready) throw error("InvalidStateError", "IndexedDB request is pending");
      return this.#error;
    }
    [setResult](value: unknown): void { this.#ready = true; this.#result = value; }
    [setError](failure: DOMException): void { this.#ready = true; this.#error = failure; }
    [setPending](): void { this.#ready = false; this.#result = undefined; this.#error = null; }
  }
  class IDBOpenDBRequest extends IDBRequest {}
  function success(request: IDBRequest, value: unknown): void {
    request[setResult](value);
    dispatchTrustedEvent(request, new Event("success"));
  }
  function failure(request: IDBRequest, cause: unknown): boolean {
    request[setError](cause instanceof DOMException ? cause : error("UnknownError", String(cause)));
    return dispatchTrustedEvent(request, new Event("error", { bubbles: true, cancelable: true }));
  }

  const enqueue = Symbol("queue request");
  const begin = Symbol("begin transaction");
  const finishOnShutdown = Symbol("finish committing transaction");
  const upgrade = Symbol("schema upgrade");
  const forgetStore = Symbol("forget a deleted store");
  const storeSchemas = Symbol("what the stores are");
  /** Counts the rows that get a key only when they are written. */
  let generated = 0;
  type Write = false | { key: Key } | "clear";
  type Operation = { clear: boolean; store: string; table?: Table; request: IDBRequest; run: (table: Table) => unknown };
  const tables = new WeakMap<Database, Map<string, Table>>();
  function tableOf(database: Database, name: string): Table {
    let known = tables.get(database);
    if (known === undefined) tables.set(database, known = new Map());
    let table = known.get(name);
    if (table === undefined) {
      const entries = database.stores.get(name);
      if (entries === undefined) throw error("NotFoundError", "Object store no longer exists");
      const schemas = database.schemas ??= new Map();
      let schema = schemas.get(name);
      if (schema === undefined) schemas.set(name, schema = plainStore());
      known.set(name, table = new Table(entries, schema));
    }
    return table;
  }
  class IDBTransaction extends EventTarget {
    #pending: Operation[] = [];
    #id = ++nextTransaction;
    // A committed transaction can be queued behind another one when shutdown
    // suspends JS. Keep its count in the host without exposing keys or values.
    #dirtyKeys?: Map<string, [Key][]>;
    #dirtyCount = 0;
    #pendingClears = 0;

    #dirtyKey(store: string, key: Key): void {
      this.#dirtyKeys ??= new Map();
      let keys = this.#dirtyKeys.get(store);
      if (!keys) this.#dirtyKeys.set(store, keys = []);
      const at = insertionPoint(keys, key);
      if (at < keys.length && compareKeys(keys[at][0], key) === 0) return;
      keys.splice(at, 0, [key]);
      this.#dirtyCount++;
    }

    #startCommit(): void {
      if (this.#committing) return;
      this.#committing = true;
      if (this.#writes || this.mode === "versionchange") {
        host.idbPending?.(this.#id, this.#dirtyCount, this.#pendingClears);
        if (!this.#pendingClears) this.#dirtyKeys = undefined;
      }
    }

    #closed = false;
    #error: DOMException | null = null;
    #writes = false;
    #aborted = false;
    #committing = false;
    #snapshot?: Snapshot;
    #stores = new Map<string, IDBObjectStore>();
    constructor(secret: typeof token, readonly db: IDBDatabase, readonly mode: Mode, names: () => string[]) {
      if (secret !== token) throw new TypeError("Illegal constructor");
      super();
      this.#names = names;
    }
    readonly #names: () => string[];
    get objectStoreNames(): DOMStringList { return new DOMStringList(this.#names); }
    get error(): DOMException | null { return this.#error; }
    objectStore(name: string): IDBObjectStore {
      name = String(name);
      if (this.#closed) throw error("InvalidStateError", "Transaction has finished");
      if (!this.#names().includes(name)) throw error("NotFoundError", "Object store does not exist");
      let store = this.#stores.get(name);
      if (store === undefined) this.#stores.set(name, store = new IDBObjectStore(token, name, this, this.db[storeSchemas].get(name)!));
      return store;
    }
    /** Lets go of a store that an upgrade deletes. What was asked of it before still gets its answer. */
    [forgetStore](name: string, table: Table): void {
      this.#stores.delete(name);
      for (const item of this.#pending) if (item.store === name) item.table ??= table;
    }
    abort(): void {
      if (this.#committing || this.#closed || this.#aborted) throw error("InvalidStateError", "Transaction is finishing");
      this.#aborted = true;
    }
    commit(): void {
      if (this.#committing || this.#closed || this.#aborted) throw error("InvalidStateError", "Transaction is finishing");
      this.#startCommit();
    }
    [enqueue](store: string, request: IDBRequest, run: (table: Table) => unknown, write: Write = false): IDBRequest {
      if (this.#committing || this.#closed || this.#aborted) throw error("TransactionInactiveError", "Transaction is inactive");
      if (write && this.mode === "readonly") throw error("ReadOnlyError", "Transaction is read-only");
      request[setPending]();
      this.#pending.push({ store, request, run, clear: write === "clear" });
      if (write) {
        this.#writes = true;
        if (host.idbPending) {
          if (write === "clear") this.#pendingClears++;
          else this.#dirtyKey(store, write.key);
        }
      }
      return request;
    }
    [finishOnShutdown](readSnapshot: () => Snapshot): void {
      if (this.#closed) return;
      this.#closed = true;
      if (!this.#committing || this.#aborted || (!this.#writes && this.mode !== "versionchange")) return;
      const snapshot = this.#snapshot ?? readSnapshot();
      if (snapshot.database === null) return;
      for (const item of this.#pending) {
        if (!host.idbShutdownTimeRemaining()) return;
        this.#execute(item, snapshot.database);
      }
      if (host.idbShutdownTimeRemaining()) persist(this.db.name, snapshot, snapshot.database, this.#id);
    }

    #execute(item: Operation, database: Database): unknown {
      const table = item.table ?? tableOf(database, item.store);
      if (item.clear && host.idbPending) {
        for (const [key] of table.entries) this.#dirtyKey(item.store, key);
        item.clear = false;
        this.#pendingClears--;
        if (this.#committing) {
          host.idbPending(this.#id, this.#dirtyCount, this.#pendingClears);
          if (!this.#pendingClears) this.#dirtyKeys = undefined;
        }
      }
      return item.run(table);
    }

    [begin](snapshot: Snapshot, done: () => void, completion?: () => void): void {
      this.#snapshot = snapshot;
      const abort = (cause: unknown) => {
        this.#closed = true;
        this.#snapshot = undefined;
        if (this.#committing) host.idbPending?.(this.#id);
        this.#dirtyKeys = undefined;
        this.#error = cause instanceof DOMException ? cause : error("AbortError", String(cause));
        for (const pending of this.#pending.splice(0)) failure(pending.request, this.#error);
        dispatchTrustedEvent(this, new Event("abort", { bubbles: true }));
        done();
      };
      const task = () => {
        if (this.#aborted || snapshot.database === null) {
          abort(error("AbortError", "Transaction was aborted"));
          return;
        }
        const item = this.#pending[0];
        if (item !== undefined) {
          let value: unknown;
          try {
            value = this.#execute(item, snapshot.database);
          } catch (cause) {
            this.#pending.shift();
            if (failure(item.request, cause)) abort(cause);
            return;
          }
          // Keep the operation pending until its effect is in the snapshot.
          // If V8 is interrupted during a write, the drain can replay it.
          this.#pending.shift();
          success(item.request, value);
          return;
        }
        this.#startCommit();
        try {
          if (this.mode === "versionchange" || this.#writes) persist(this.db.name, snapshot, snapshot.database, this.#id);
        } catch (cause) {
          abort(cause);
          return;
        }
        this.#closed = true;
        this.#snapshot = undefined;
        dispatchTrustedEvent(this, new Event("complete"));
        completion?.();
        done();
      };
      const advance = () => {
        if (this.#closed) return;
        if (!this.#aborted && this.#pending.length === 0) this.#startCommit();
        host.postTask(task, advance);
      };
      host.postTask(task, advance);
    }
  }

  const stepCursor = Symbol("step cursor");
  type Direction = "next" | "nextunique" | "prev" | "prevunique";
  type Source = IDBObjectStore | IDBIndex;
  const storeOf = (source: Source): IDBObjectStore => source instanceof IDBIndex ? source.objectStore : source;
  const indexOf = (source: Source): string | undefined => source instanceof IDBIndex ? source.name : undefined;
  function ask(source: Source, run: (table: Table) => unknown, write: Write = false, request?: IDBRequest): IDBRequest {
    const store = storeOf(source), { transaction } = store;
    return transaction[enqueue](store.name, request ?? new IDBRequest(token, source, transaction), run, write);
  }

  /** What stores and indexes are asked alike. */
  const reads = {
    get(source: Source, query: unknown): IDBRequest { return first(source, query, row => host.cloneMessage(row[1])); },
    getKey(source: Source, query: unknown): IDBRequest { return first(source, query, row => host.cloneMessage(primaryOf(row))); },
    count(source: Source, query: unknown): IDBRequest {
      const range = rangeOf(query);
      return ask(source, table => {
        const [start, end] = spanOf(table.rows(indexOf(source)), range);
        return end - start;
      });
    },
    all(source: Source, query: unknown, count: unknown, part: (row: Row) => unknown): IDBRequest {
      const range = rangeOf(query), limit = count === undefined ? 0 : Number(count);
      if (!Number.isInteger(limit) || limit < 0 || limit > 0xffff_ffff) throw new TypeError("Invalid IndexedDB count");
      return ask(source, table => {
        const rows = table.rows(indexOf(source)), [start, end] = spanOf(rows, range);
        return host.cloneMessage(rows.slice(start, limit === 0 ? end : Math.min(end, start + limit)).map(part));
      });
    },
    cursor(source: Source, query: unknown, direction: Direction, withValue: boolean): IDBRequest {
      direction = String(direction) as Direction;
      if (!["next", "nextunique", "prev", "prevunique"].includes(direction)) throw new TypeError("Invalid cursor direction");
      const range = rangeOf(query), request = new IDBRequest(token, source, storeOf(source).transaction);
      new (withValue ? IDBCursorWithValue : IDBCursor)(token, source, direction, request, range)[stepCursor]();
      return request;
    },
  };
  function first(source: Source, query: unknown, part: (row: Row) => unknown): IDBRequest {
    const range = rangeOf(query);
    if (range === null) throw error("DataError", "No key or key range specified.");
    return ask(source, table => {
      const rows = table.rows(indexOf(source)), [start, end] = spanOf(rows, range);
      return start < end ? part(rows[start]) : undefined;
    });
  }

  class IDBCursor {
    #position?: Row;
    #key?: Key;
    #primary?: Key;
    #value: unknown;
    #ready = false;
    static value = (cursor: IDBCursor): unknown => cursor.#value;

    constructor(secret: typeof token, readonly source: Source,
      readonly direction: Direction, readonly request: IDBRequest, range: IDBKeyRange | null) {
      if (secret !== token) throw new TypeError("Illegal constructor");
      this.#range = range;
    }
    readonly #range: IDBKeyRange | null;
    get key(): Key | undefined { return this.#key; }
    get primaryKey(): Key | undefined { return this.#primary; }
    get #forward(): boolean { return this.direction.startsWith("next"); }

    #checkReady(): void {
      if (!this.#ready) throw error("InvalidStateError", "The cursor is being iterated or has iterated past its end.");
    }
    continue(key?: unknown): void {
      this.#checkReady();
      const next = key === undefined ? undefined : normalizeKey(key);
      if (next !== undefined && compareKeys(next, this.#position![0]) * (this.#forward ? 1 : -1) <= 0) {
        throw error("DataError", `The parameter is ${this.#forward ? "less" : "greater"} than or equal to this cursor's position.`);
      }
      this[stepCursor](next);
    }
    continuePrimaryKey(key: unknown, primaryKey: unknown): void {
      if (!(this.source instanceof IDBIndex)) throw error("InvalidAccessError", "The cursor's source is not an index.");
      if (this.direction.endsWith("unique")) throw error("InvalidAccessError", "The cursor's direction is not 'next' or 'prev'.");
      this.#checkReady();
      const next = normalizeKey(key), primary = normalizeKey(primaryKey);
      if (compareRows(this.#position!, next, primary) * (this.#forward ? -1 : 1) <= 0) {
        throw error("DataError", "The parameters are not past this cursor's position.");
      }
      this[stepCursor](next, 1, primary);
    }
    advance(count: number): void {
      count = Number(count);
      if (!Number.isInteger(count) || count < 1 || count > 0xffff_ffff) throw new TypeError("Invalid cursor count");
      this.#checkReady();
      this[stepCursor](undefined, count);
    }
    #writable(): Key {
      this.#checkReady();
      if (!(this instanceof IDBCursorWithValue)) throw error("InvalidStateError", "The cursor is a key cursor.");
      return primaryOf(this.#position!);
    }
    update(value: unknown): IDBRequest {
      const key = this.#writable(), store = storeOf(this.source), clone = host.cloneMessage(value);
      if (store.keyPath !== null) {
        const own = keyAt(clone, store.keyPath as string | string[]);
        if (own === undefined || compareKeys(own, key) !== 0) throw error("DataError", "The effective object store of this cursor uses in-line keys and evaluating the key path of the value parameter results in a different value than the cursor's effective key.");
      }
      return ask(this.source, table => {
        table.put(key, clone, true);
        return host.cloneMessage(key);
      }, { key }, new IDBRequest(token, this, store.transaction));
    }
    delete(): IDBRequest {
      const key = this.#writable();
      return ask(this.source, table => {
        const at = table.find(key);
        if (at !== undefined) table.remove(at, at + 1);
      }, { key }, new IDBRequest(token, this, storeOf(this.source).transaction));
    }

    /** The row after the position, or from a key on, in the direction of the cursor. */
    #next(rows: readonly Row[], start: number, end: number, seek?: Key, primary?: Key): number | undefined {
      const position = this.#position, unique = this.direction.endsWith("unique");
      let at = this.#forward ? start : end - 1;
      if (this.#forward) {
        if (position !== undefined) at = Math.max(at, rowIndex(rows, position[0], unique ? undefined : primaryOf(position), true));
        if (seek !== undefined) at = Math.max(at, rowIndex(rows, seek, primary, false));
      } else {
        if (position !== undefined) at = Math.min(at, rowIndex(rows, position[0], unique ? undefined : primaryOf(position), false) - 1);
        if (seek !== undefined) at = Math.min(at, rowIndex(rows, seek, primary, true) - 1);
      }
      if (at < start || at >= end) return undefined;
      // Of several with one key the first counts, in both directions.
      return unique && !this.#forward ? Math.max(start, rowIndex(rows, rows[at][0], undefined, false)) : at;
    }
    [stepCursor](seek?: Key, count = 1, primary?: Key): void {
      ask(this.source, table => {
        const rows = table.rows(indexOf(this.source)), [start, end] = spanOf(rows, this.#range);
        for (let left = count; left > 0; left--) {
          const at = this.#next(rows, start, end, seek, primary);
          if (at === undefined) {
            this.#key = this.#primary = this.#value = undefined;
            return null;
          }
          this.#position = rows[at];
        }
        const row = this.#position!;
        [this.#key, this.#primary] = host.cloneMessage([row[0], primaryOf(row)]);
        this.#value = this instanceof IDBCursorWithValue ? host.cloneMessage(row[1]) : undefined;
        this.#ready = true;
        return this;
      }, false, this.request);
      this.#ready = false;
    }
  }
  const cursorValue = IDBCursor.value;
  Reflect.deleteProperty(IDBCursor, "value");

  class IDBCursorWithValue extends IDBCursor {
    get value(): unknown { return cursorValue(this); }
  }

  class IDBIndex {
    readonly #schema: IndexSchema;
    constructor(secret: typeof token, readonly name: string, readonly objectStore: IDBObjectStore, schema: IndexSchema) {
      if (secret !== token) throw new TypeError("Illegal constructor");
      this.#schema = schema;
    }
    get keyPath(): string | string[] { return copyPath(this.#schema.keyPath)!; }
    get unique(): boolean { return this.#schema.unique; }
    get multiEntry(): boolean { return this.#schema.multiEntry; }
    get(query: unknown): IDBRequest { return needsQuery(arguments), reads.get(this, query); }
    getKey(query: unknown): IDBRequest { return needsQuery(arguments), reads.getKey(this, query); }
    getAll(query?: unknown, count?: number): IDBRequest { return reads.all(this, query, count, row => row[1]); }
    getAllKeys(query?: unknown, count?: number): IDBRequest { return reads.all(this, query, count, primaryOf); }
    count(query?: unknown): IDBRequest { return reads.count(this, query); }
    openCursor(query?: unknown, direction: Direction = "next"): IDBRequest { return reads.cursor(this, query, direction, true); }
    openKeyCursor(query?: unknown, direction: Direction = "next"): IDBRequest { return reads.cursor(this, query, direction, false); }
  }
  const copyPath = (path: KeyPath): KeyPath => Array.isArray(path) ? [...path] : path;

  class IDBObjectStore {
    readonly #schema: StoreSchema;
    readonly #indexes = new Map<string, IDBIndex>();
    constructor(secret: typeof token, readonly name: string, readonly transaction: IDBTransaction, schema: StoreSchema) {
      if (secret !== token) throw new TypeError("Illegal constructor");
      this.#schema = schema;
    }
    get keyPath(): KeyPath { return copyPath(this.#schema.keyPath); }
    get autoIncrement(): boolean { return this.#schema.autoIncrement; }
    get indexNames(): DOMStringList { return new DOMStringList(() => [...this.#schema.indexes.keys()].sort()); }

    get(query: unknown): IDBRequest { return needsQuery(arguments), reads.get(this, query); }
    getKey(query: unknown): IDBRequest { return needsQuery(arguments), reads.getKey(this, query); }
    getAll(query?: unknown, count?: number): IDBRequest { return reads.all(this, query, count, row => row[1]); }
    getAllKeys(query?: unknown, count?: number): IDBRequest { return reads.all(this, query, count, primaryOf); }
    count(query?: unknown): IDBRequest { return reads.count(this, query); }
    openCursor(query?: unknown, direction: Direction = "next"): IDBRequest { return reads.cursor(this, query, direction, true); }
    openKeyCursor(query?: unknown, direction: Direction = "next"): IDBRequest { return reads.cursor(this, query, direction, false); }

    put(value: unknown, key?: unknown): IDBRequest { return this.#write(value, key, true); }
    add(value: unknown, key?: unknown): IDBRequest { return this.#write(value, key, false); }
    #write(value: unknown, given: unknown, replace: boolean): IDBRequest {
      const { keyPath, autoIncrement } = this.#schema;
      if (this.transaction.mode === "readonly") throw error("ReadOnlyError", "The transaction is read-only.");
      if (keyPath !== null && given !== undefined) throw error("DataError", "The object store uses in-line keys and the key parameter was provided.");
      if (keyPath === null && !autoIncrement && given === undefined) {
        throw error("DataError", "The object store uses out-of-line keys and has no key generator and the key parameter was not provided.");
      }
      let key = given === undefined ? undefined : normalizeKey(given);
      const clone = host.cloneMessage(value);
      if (keyPath !== null) {
        key = keyAt(clone, keyPath);
        if (key === undefined && !autoIncrement) throw error("DataError", "Evaluating the object store's key path did not yield a value.");
        if (key === undefined && !canInject(clone, keyPath as string)) throw error("DataError", "A generated key could not be inserted into the value.");
      }
      return ask(this, table => {
        const { schema } = table;
        let own = key;
        if (own === undefined) {
          if (schema.next > 2 ** 53) throw error("ConstraintError", "Maximum key generator value reached.");
          own = schema.next;
          if (keyPath !== null) inject(clone, keyPath as string, own);
        }
        table.put(own, clone, replace);
        if (schema.autoIncrement && typeof own === "number" && own >= schema.next) schema.next = Math.min(Math.floor(own), 2 ** 53) + 1;
        return host.cloneMessage(own);
      }, { key: key ?? [++generated, "generated"] });
    }
    delete(query: unknown): IDBRequest {
      needsQuery(arguments);
      const range = rangeOf(query);
      if (range === null) throw error("DataError", "No key or key range specified.");
      const one = range.lower !== undefined && range.lower === range.upper ? range.lower : undefined;
      return ask(this, table => { table.remove(...spanOf(table.rows(), range)); }, one === undefined ? { key: [++generated, "range"] } : { key: one });
    }
    clear(): IDBRequest { return ask(this, table => { table.remove(0, Infinity); }, "clear"); }

    index(name: string): IDBIndex {
      name = String(name);
      const schema = this.#schema.indexes.get(name);
      if (schema === undefined) throw error("NotFoundError", "The specified index was not found.");
      let index = this.#indexes.get(name);
      if (index === undefined) this.#indexes.set(name, index = new IDBIndex(token, name, this, schema));
      return index;
    }
    #checkUpgrade(): void {
      if (this.transaction.mode !== "versionchange") throw error("InvalidStateError", "The database is not running a version change transaction.");
    }
    createIndex(name: string, keyPath: string | string[], options: { unique?: boolean; multiEntry?: boolean } | null = {}): IDBIndex {
      this.#checkUpgrade();
      name = String(name);
      if (this.#schema.indexes.has(name)) throw error("ConstraintError", "An index with the specified name already exists.");
      const path = checkPath(keyPath), schema = { keyPath: path, unique: Boolean(options?.unique), multiEntry: Boolean(options?.multiEntry) };
      if (Array.isArray(path) && schema.multiEntry) throw error("InvalidAccessError", "The keyPath argument was an array and the multiEntry option is true.");
      // Values from before can break its rule, which ends the upgrade.
      const request = new IDBRequest(token, this, this.transaction);
      ask(this, table => {
        if (schema.unique && this.#schema.indexes.get(name) === schema && table.hasDuplicates(name)) {
          throw error("ConstraintError", `Unable to add key to index '${name}': at least one key does not satisfy the uniqueness requirements.`);
        }
      }, false, request);
      this.#schema.indexes.set(name, schema);
      return this.index(name);
    }
    deleteIndex(name: string): void {
      this.#checkUpgrade();
      name = String(name);
      if (!this.#schema.indexes.delete(name)) throw error("NotFoundError", "The specified index was not found.");
      this.#indexes.delete(name);
      ask(this, table => { table.forget(name); });
    }
  }

  class IDBDatabase extends EventTarget {
    [storeSchemas]: Map<string, StoreSchema>;
    get objectStoreNames(): DOMStringList { return new DOMStringList(() => [...this[storeSchemas].keys()].sort()); }
    #connection = 0;
    #active = 0;
    [connected](): void {
      if (this.#closed || !host.idbCoordinate) return;
      this.#connection = ++nextConnection;
      connections.set(this.#connection, this);
      host.idbCoordinate("connect", this.name, this.#connection);
    }
    #disconnect(): void {
      if (this.#closed && this.#active === 0 && this.#connection) {
        host.idbCoordinate!("disconnect", this.name, this.#connection);
        connections.delete(this.#connection);
        this.#connection = 0;
      }
    }
    #closed = false;
    [upgrade]: { database: Database; transaction: IDBTransaction } | null = null;
    constructor(secret: typeof token, readonly name: string, database: Database) {
      if (secret !== token) throw new TypeError("Illegal constructor");
      super();
      this.version = database.version;
      const schemas = database.schemas ??= new Map();
      for (const name of database.stores.keys()) if (!schemas.has(name)) schemas.set(name, plainStore());
      this[storeSchemas] = schemas;
    }
    readonly version: number;

    createObjectStore(name: string, options: { keyPath?: KeyPath; autoIncrement?: boolean } | null = {}): IDBObjectStore {
      name = String(name);
      const pending = this[upgrade];
      if (pending === null) throw error("InvalidStateError", "The database is not running a version change transaction.");
      const keyPath = options?.keyPath == null ? null : checkPath(options.keyPath), autoIncrement = Boolean(options?.autoIncrement);
      if (pending.database.stores.has(name)) throw error("ConstraintError", "An object store with the specified name already exists.");
      if (autoIncrement && (keyPath === "" || Array.isArray(keyPath))) {
        throw error("InvalidAccessError", "The autoIncrement option was set but the keyPath option was empty or an array.");
      }
      pending.database.stores.set(name, []);
      this[storeSchemas].set(name, { ...plainStore(), keyPath, autoIncrement });
      return pending.transaction.objectStore(name);
    }
    deleteObjectStore(name: string): void {
      name = String(name);
      const pending = this[upgrade];
      if (pending === null) throw error("InvalidStateError", "The database is not running a version change transaction.");
      if (!pending.database.stores.has(name)) throw error("NotFoundError", "The specified object store was not found.");
      pending.transaction[forgetStore](name, tableOf(pending.database, name));
      pending.database.stores.delete(name);
      this[storeSchemas].delete(name);
      tables.get(pending.database)!.delete(name);
    }
    transaction(storeNames: string | Iterable<string>, mode: Mode = "readonly"): IDBTransaction {
      if (this.#closed || this[upgrade] !== null) throw error("InvalidStateError", "Database is not available for transactions");
      if (mode !== "readonly" && mode !== "readwrite") throw new TypeError("Invalid IndexedDB transaction mode");
      const names = [...new Set(typeof storeNames === "string" ? [storeNames] : Array.from(storeNames, String))].sort();
      if (names.length === 0) throw error("InvalidAccessError", "No object stores in the transaction");
      if (!names.every(name => this[storeSchemas].has(name))) throw error("NotFoundError", "Object store does not exist");
      const transaction = new IDBTransaction(token, this, mode, () => names);
      this.#active++;
      schedule(this.name, {
        start: release => {
          const done = () => { this.#active--; this.#disconnect(); release(); };
          try {
            transaction[begin](read(this.name), done);
          } catch {
            transaction[begin]({ revision: 0, database: null, persistent: false }, done);
          }
        },
        finishOnShutdown: () => transaction[finishOnShutdown](() => read(this.name)),
      }, 1);
      return transaction;
    }
    close(): void { this.#closed = true; this.#disconnect(); }
  }

  class IDBFactory {
    constructor(secret: typeof token) { if (secret !== token) throw new TypeError("Illegal constructor"); }
    cmp(a: unknown, b: unknown): number { return compareKeys(normalizeKey(a), normalizeKey(b)); }
    open(name: string, version?: number): IDBOpenDBRequest {
      if (arguments.length === 0) throw new TypeError("Expected IndexedDB database name");
      name = String(name);
      if (version !== undefined) {
        version = Math.trunc(Number(version));
        if (!Number.isSafeInteger(version) || version < 1) throw new TypeError("Invalid IndexedDB version");
      }
      const request = new IDBOpenDBRequest(token);
      const job: DatabaseJob = {
        start: done => {
          try {
            const snapshot = read(name);
            const old = snapshot.database?.version ?? 0;
            const next = version ?? (old || 1);
            if (old > next) throw error("VersionError", "The database has a newer version");
            if (old !== next && waitForConnections(name, request, old, next, () => job.start(done))) return;
            const { stores = new Map<string, Entries>(), schemas } = snapshot.database ?? {};
            const database: Database = { version: next, stores, schemas };
            const db = new IDBDatabase(token, name, database);
            if (old === next) {
              db[connected]();
              success(request, db);
              done();
              return;
            }
            const upgraded = new IDBTransaction(token, db, "versionchange", () => [...db.objectStoreNames]);
            job.finishOnShutdown = () => upgraded[finishOnShutdown](() => ({ ...snapshot, database }));
            db[upgrade] = { database, transaction: upgraded };
            request[setResult](db);
            Object.defineProperty(request, "transaction", { configurable: true, value: upgraded });
            upgraded.addEventListener("abort", () => {
              Object.defineProperty(request, "transaction", { value: null });
              failure(request, error("AbortError", "Version change transaction was aborted in upgradeneeded event handler."));
            }, { once: true });
            dispatchTrustedEvent(request, new IDBVersionChangeEvent("upgradeneeded", { oldVersion: old, newVersion: next }));
            upgraded[begin]({ ...snapshot, database }, done, () => {
              db[upgrade] = null;
              Object.defineProperty(request, "transaction", { value: null });
              db[connected]();
              success(request, db);
            });
          } catch (cause) {
            failure(request, cause);
            done();
          }
        },
      };
      schedule(name, job);
      return request;
    }
    async databases(): Promise<{ name: string; version: number }[]> {
      const kept = host.idbAll() ?? [...volatile.values()].flatMap(([, bytes]) => bytes ?? []);
      const all = kept.map(bytes => host.deserializeValue<Database>(bytes));
      // One from before names were stored has its name back with its next change.
      return all.flatMap(({ name, version }) => name === undefined ? [] : { name, version });
    }
    deleteDatabase(name: string): IDBOpenDBRequest {
      name = String(name);
      const request = new IDBOpenDBRequest(token);
      const job: DatabaseJob = {
        start: done => {
          try {
            const snapshot = read(name);
            if (snapshot.database && waitForConnections(name, request, snapshot.database.version, null, () => job.start(done))) return;
            if (snapshot.database !== null) {
              const id = ++nextTransaction;
              if (host.idbPending) {
                let entries = 0;
                for (const store of snapshot.database.stores.values()) entries += store.length;
                host.idbPending(id, entries);
              }
              try { persist(name, snapshot, null, id); }
              catch (cause) { host.idbPending?.(id); throw cause; }
            }
            request[setResult](undefined);
            dispatchTrustedEvent(request, new IDBVersionChangeEvent("success", { oldVersion: snapshot.database?.version ?? 0 }));
          } catch (cause) {
            failure(request, cause);
          }
          done();
        },
      };
      schedule(name, job);
      return request;
    }
  }

  for (const [Type, events] of [
    [IDBRequest, ["success", "error"]], [IDBOpenDBRequest, ["upgradeneeded", "blocked"]],
    [IDBTransaction, ["complete", "abort", "error"]], [IDBDatabase, ["close", "versionchange", "error", "abort"]],
  ] as const) {
    for (const event of events) reflectedEvent(Type.prototype, event);
  }
  webInterfaces(IDBFactory, IDBRequest, IDBOpenDBRequest, IDBDatabase, IDBTransaction, IDBObjectStore, IDBIndex, IDBCursor, IDBCursorWithValue);
  Object.assign(global, { indexedDB: new IDBFactory(token), IDBFactory, IDBRequest, IDBOpenDBRequest,
    IDBDatabase, IDBTransaction, IDBObjectStore, IDBIndex, IDBKeyRange, DOMStringList, IDBCursor, IDBCursorWithValue, IDBVersionChangeEvent });
  return () => {
    for (const queue of jobs.values()) {
      for (const job of queue) {
        if (!host.idbShutdownTimeRemaining()) return;
        try { job.finishOnShutdown?.(); } catch { /* Failed transactions roll back. */ }
      }
    }
  };
}
