// SPDX-License-Identifier: MIT

import { AbortController, AbortSignal } from "./abort.js";
import { combine, dataSize, installDisk, joinData, readChunks, readData, sliceData, STREAM_READ } from "./disk.js";
import type { BlobData, Bytes, DiskHost, FileInfo } from "./disk.js";
import type { DOMFile } from "./file-list.js";
import { pipe, pipeOptions } from "./streams/pipe.js";
import { Readable, Reader, tee } from "./streams/readable-core.js";
import { isReadableStream, readableCore, wrapReadable } from "./streams/readable.js";
import type { ReadableStream } from "./streams/readable.js";
import { TransformStream } from "./streams/transform.js";
import { writableCore } from "./streams/writable.js";
import { URLSearchParams } from "./url.js";
import type { ParsedURL } from "./url.js";

export type HeaderPairs = [string, string][];
type HeadersInit = Headers | Iterable<Iterable<string>> | Record<string, string>;
export type BodyInit = string | ArrayBuffer | ArrayBufferView | NetworkBlob | URLSearchParams | FormDataLike;
type StreamInit = BodyInit | ReadableStream;
type FormDataValue = string | NetworkBlob;
/** The public surface of the global FormData that bodies read and build. */
type FormDataLike = Iterable<[string, FormDataValue]> & {
  append(name: string, value: FormDataValue, filename?: string): void;
};
export type NetworkBlob = {
  readonly type: string;
  readonly size: number;
  bytes(): Promise<Uint8Array<ArrayBuffer>>;
  arrayBuffer(): Promise<ArrayBuffer>;
  text(): Promise<string>;
};
type BlobMetadata = [data: BlobData, mime: string, name?: string, modified?: number, path?: string];
const blobs = new WeakMap<object, BlobMetadata>();
let nativeBlobs: Pick<FetchHost, "markBlob" | "blobMetadata"> = {};

function setBlobInfo(blob: object, metadata: BlobMetadata): void {
  blobs.set(blob, metadata);
  nativeBlobs.markBlob?.(blob, ...metadata);
}

function blobInfo(value: unknown): BlobMetadata | undefined {
  if (typeof value !== "object" || value === null) return undefined;
  const metadata = blobs.get(value) ?? nativeBlobs.blobMetadata?.(value);
  if (metadata !== undefined) blobs.set(value, metadata);
  return metadata;
}

/** What a Blob holds, or undefined for another value. */
export function blobData(value: unknown): BlobData | undefined {
  return blobInfo(value)?.[0];
}

/** A copy of the contents of a Blob, or undefined for another value. */
export async function blobBytes(value: unknown): Promise<Bytes | undefined> {
  const data = blobData(value);
  return data && readData(data);
}

/** A File that is read from disk when a script asks for its contents. */
export function diskFile(global: { File?: unknown }, [name, type, modified, size, handle, , path]: FileInfo): DOMFile {
  const file = Object.create((global.File as { prototype: DOMFile }).prototype) as DOMFile;
  setBlobInfo(file, [[[handle, 0, size]], type, name, modified, path]);
  return file;
}

export const token = /^[!#$%&'*+.^_`|~0-9A-Za-z-]+(?![\s\S])/;

function headerName(value: unknown): string {
  const name = String(value);
  if (!token.test(name)) throw new TypeError("Invalid header name");
  return name.toLowerCase();
}

function headerValue(value: unknown): string {
  const text = String(value).replace(/^[\t ]+|[\t ]+$/g, "");
  if (/[\0\r\n\u0100-\uffff]/.test(text)) throw new TypeError("Invalid header value");
  return text;
}

export class Headers {
  #values = new Map<string, string[]>();
  #immutable = false;

  constructor(init?: HeadersInit) {
    if (init === undefined) return;
    if (typeof init !== "object" || init === null) throw new TypeError("Invalid headers");
    if (init instanceof Headers) {
      for (const [name, values] of init.#values) this.#values.set(name, [...values]);
    } else if (Symbol.iterator in init) {
      for (const pair of init as Iterable<Iterable<string>>) {
        const values = [...pair];
        if (values.length !== 2) throw new TypeError("A header must have two items");
        this.append(values[0], values[1]);
      }
    } else {
      for (const [name, value] of Object.entries(init)) this.append(name, value);
    }
  }

  static immutable(init?: HeadersInit): Headers {
    const headers = new Headers(init);
    headers.#immutable = true;
    return headers;
  }

  #check(): void {
    if (this.#immutable) throw new TypeError("Headers are immutable");
  }
  append(name: string, value: string): void {
    const key = headerName(name), text = headerValue(value);
    this.#check();
    const old = this.#values.get(key);
    if (old === undefined) this.#values.set(key, [text]);
    else old.push(text);
  }
  set(name: string, value: string): void {
    const key = headerName(name), text = headerValue(value);
    this.#check();
    this.#values.set(key, [text]);
  }
  delete(name: string): void {
    const key = headerName(name);
    this.#check();
    this.#values.delete(key);
  }
  has(name: string): boolean { return this.#values.has(headerName(name)); }
  get(name: string): string | null { return this.#values.get(headerName(name))?.join(", ") ?? null; }
  getSetCookie(): string[] { return [...(this.#values.get("set-cookie") ?? [])]; }

  *entries(): IterableIterator<[string, string]> {
    for (const key of [...this.#values.keys()].sort()) {
      const values = this.#values.get(key)!;
      if (key === "set-cookie") {
        for (const value of values) yield [key, value];
      } else {
        yield [key, values.join(", ")];
      }
    }
  }
  *keys(): IterableIterator<string> { for (const [name] of this) yield name; }
  *values(): IterableIterator<string> { for (const [, value] of this) yield value; }
  [Symbol.iterator](): IterableIterator<[string, string]> { return this.entries(); }
  forEach(callback: (value: string, key: string, headers: this) => void, thisArg?: unknown): void {
    for (const [name, value] of this) callback.call(thisArg, value, name, this);
  }
}

type RedirectMode = "follow" | "error" | "manual";
export type FetchHost = DiskHost & {
  parseURL(input: string, base?: string | null): ParsedURL | undefined;
  utf8Encode(input: string): Uint8Array<ArrayBuffer>;
  utf8Decode(input: Uint8Array): string;
  base64Encode?(bytes: Uint8Array, url: boolean): string;
  markBlob?(object: object, ...metadata: BlobMetadata): void;
  blobMetadata?(object: object): BlobMetadata | undefined;
  fetchStart(id: number, url: string, method: string, headers: HeaderPairs, body: BlobData | undefined, redirect: RedirectMode | "same-origin", credentials: boolean,
    progress: boolean): void;
  fetchCredit(id: number, bytes: number): void;
  fetchCancel(id: number): void;
};

type ByteStream = ReadableStream<Bytes>;
type ByteSource = { start?(): void; pull?(): unknown; cancel?(reason: unknown): unknown };

/** How much of a body is read ahead of the page, which lets small unread responses finish. */
export const READ_AHEAD = 64 * 1024;

function byteStream(source: ByteSource, limit = READ_AHEAD): Readable<Bytes> {
  return new Readable<Bytes>(source, { limit, size: chunk => (chunk as Bytes).byteLength }).start();
}

function buffered(data: Bytes): ByteStream {
  const stream = byteStream({});
  if (data.length !== 0) stream.enqueue(data);
  stream.close();
  return wrapReadable(stream);
}

/** A stream of what a Blob holds, which fails with a TypeError when a file cannot be read. */
function dataStream(data: BlobData, failure = "Failed to fetch"): ByteStream {
  if (data instanceof Uint8Array) return buffered(data.slice());
  const chunks = readChunks(data, STREAM_READ);
  // Nothing is read ahead, as the host reads the files of a request itself.
  const stream = byteStream({
    async pull() {
      while (true) {
        let next: IteratorResult<Bytes, void>;
        try { next = await chunks.next(); }
        catch { throw new TypeError(failure); }
        if (next.done) return stream.close();
        // A stream of bytes has no empty chunks.
        if (next.value.length !== 0) return stream.enqueue(next.value);
      }
    },
    cancel: () => chunks.return(),
  }, 0);
  return wrapReadable(stream);
}

async function collect(stream: ByteStream): Promise<Bytes> {
  const reader = new Reader(readableCore(stream));
  const chunks = [];
  let length = 0;
  while (true) {
    const { done, value } = await reader.next();
    if (done) return combine(chunks, length);
    if (!(value instanceof Uint8Array)) {
      const error = new TypeError("A body stream may only contain Uint8Array chunks");
      reader.attached().cancel(error).catch(() => {});
      throw error;
    }
    chunks.push(value);
    length += value.length;
  }
}

function unusable(stream: ReadableStream): boolean {
  return stream.locked || readableCore(stream).disturbed;
}

/** The stream a body init brings itself, which a body may only take over untouched. */
function ownStream(value: unknown): ByteStream | undefined {
  if (!isReadableStream(value)) return undefined;
  if (unusable(value)) throw new TypeError("The body stream is locked or already used");
  return value as ByteStream;
}

function encode(host: FetchHost, value: BodyInit): BlobData {
  if (value instanceof ArrayBuffer) return new Uint8Array(value.slice(0));
  if (ArrayBuffer.isView(value)) return new Uint8Array(new Uint8Array(value.buffer, value.byteOffset, value.byteLength));
  return blobData(value) ?? host.utf8Encode(String(value));
}

type BlobOptions = { type?: string; endings?: "transparent" | "native" };

function createBlob(host: FetchHost) {
  nativeBlobs = host;
  class Blob {
    constructor(parts: Iterable<BodyInit> = [], options: BlobOptions = {}) {
      if (typeof parts === "string") throw new TypeError("Expected an iterable of Blob parts");
      const endings = options.endings ?? "transparent";
      if (endings !== "transparent" && endings !== "native") throw new TypeError("Invalid Blob endings");
      const data = joinData(Array.from(parts, part =>
        encode(host, typeof part === "string" && endings === "native" ? part.replace(/\r\n?/g, "\n") : part)));
      const type = String(options.type ?? "");
      const mime = /^[\x20-\x7e]*$(?![\s\S])/.test(type) ? type.toLowerCase() : "";
      setBlobInfo(this, [data, mime]);
    }
    get type(): string { return blobInfo(this)![1]; }
    get size(): number { return dataSize(blobData(this)!); }
    slice(start?: number, end?: number, type?: string): Blob {
      const data = sliceData(blobData(this)!, start, end);
      const blob = new Blob(data instanceof Uint8Array ? [data] : [], { type });
      if (!(data instanceof Uint8Array)) setBlobInfo(blob, [data, blob.type]);
      return blob;
    }
    stream(): ByteStream { return dataStream(blobData(this)!, "network error"); }
    async bytes(): Promise<Bytes> { return readData(blobData(this)!); }
    async arrayBuffer(): Promise<ArrayBuffer> { return (await this.bytes()).buffer; }
    async text(): Promise<string> {
      const data = blobData(this)!;
      return host.utf8Decode(data instanceof Uint8Array ? data : await readData(data)).replace(/^\ufeff/, "");
    }
    get [Symbol.toStringTag](): string { return "Blob"; }
  }

  class File extends Blob {
    constructor(parts: Iterable<BodyInit>, name: string, options: BlobOptions & { lastModified?: number } = {}) {
      if (arguments.length < 2 || parts === undefined) throw new TypeError("File requires parts and a name");
      super(parts, options);
      const fileName = String(name).toWellFormed();
      const modified = options.lastModified === undefined ? Date.now() : Number(options.lastModified);
      const time = Number.isFinite(modified) ? Math.trunc(modified) : 0;
      const [data, mime] = blobInfo(this)!;
      setBlobInfo(this, [data, mime, fileName, time]);
    }
    get name(): string { return blobInfo(this)![2]!; }
    get lastModified(): number { return blobInfo(this)![3]!; }
    get webkitRelativePath(): string { return blobInfo(this)![4] ?? ""; }
    override get [Symbol.toStringTag](): string { return "File"; }
  }
  return { Blob, File };
}

/** The address of a request, which carries no user name or password. */
export function networkURL(url: ParsedURL): string {
  return url.username || url.password ? url.href.replace(/^([^:]*:\/\/)[^@/?#]*@/, "$1") : url.href;
}

type Extracted = { data: BlobData; type: string };

function formBoundary(): string {
  const alphabet = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
  let suffix = "";
  for (let i = 0; i < 16; i++) suffix += alphabet[Math.floor(Math.random() * alphabet.length)];
  return "----VelliumFormBoundary" + suffix;
}

// HTML's multipart/form-data encoding algorithm: names and string values get
// CRLF line breaks, and quotes and line breaks in the header parameters are
// percent-escaped.
function multipart(host: FetchHost, entries: Iterable<[string, FormDataValue]>): Extracted {
  const boundary = formBoundary();
  const crlf = (text: string) => text.replace(/\r\n|\r|\n/g, "\r\n");
  const escape = (text: string) => text.replace(/\n/g, "%0A").replace(/\r/g, "%0D").replace(/"/g, "%22");
  const parts: BlobData[] = [];
  for (const [name, value] of entries) {
    let header = `--${boundary}\r\nContent-Disposition: form-data; name="${escape(crlf(name))}"`;
    const info = blobInfo(value);
    if (info === undefined) {
      parts.push(host.utf8Encode(`${header}\r\n\r\n${crlf(String(value))}\r\n`));
      continue;
    }
    // As in Chromium, a file from a folder goes by its path in there.
    const filename = info[4] || String((value as NetworkBlob & { name?: string }).name ?? "blob");
    header += `; filename="${escape(filename)}"\r\nContent-Type: ${info[1] || "application/octet-stream"}`;
    parts.push(host.utf8Encode(`${header}\r\n\r\n`), info[0], host.utf8Encode("\r\n"));
  }
  parts.push(host.utf8Encode(`--${boundary}--\r\n`));
  return {
    data: joinData(parts),
    type: `multipart/form-data; boundary=${boundary}`,
  };
}

/** Moves a body to a new request, which leaves the old one used. */
function takeBody(body: ByteStream): ByteStream {
  const { readable, writable } = new TransformStream<Bytes, Bytes>();
  pipe(readableCore(body), writableCore(writable), pipeOptions(undefined)).catch(() => {});
  return readable;
}

/**
 * Fetch's "extract a body": the data a body init sends and the Content-Type
 * it implies. FormData is the global's own class, looked up when a body is
 * built, so fetch and FormData can be installed in either order.
 */
export function extractBody(host: FetchHost, value: BodyInit | null | undefined, global: Record<PropertyKey, unknown>): Extracted | null {
  if (value == null) return null;
  if (value instanceof URLSearchParams) {
    return { data: host.utf8Encode(value.toString()), type: "application/x-www-form-urlencoded;charset=UTF-8" };
  }
  const FormData = global.FormData as (new () => FormDataLike) | undefined;
  if (typeof FormData === "function" && value instanceof FormData) return multipart(host, value);
  if (value instanceof ArrayBuffer || ArrayBuffer.isView(value)) return { data: encode(host, value), type: "" };
  const data = blobData(value);
  if (data !== undefined) return { data, type: (value as NetworkBlob).type };
  return { data: host.utf8Encode(String(value)), type: "text/plain;charset=UTF-8" };
}

function indexOfBytes(haystack: Uint8Array, needle: Uint8Array, from: number): number {
  outer: for (let i = from; i <= haystack.length - needle.length; i++) {
    for (let j = 0; j < needle.length; j++) if (haystack[i + j] !== needle[j]) continue outer;
    return i;
  }
  return -1;
}

/** The parameter `name` of a header value such as a Content-Type, unquoted. */
function headerParameter(header: string, name: string): string | undefined {
  for (const part of header.split(";").slice(1)) {
    const split = part.indexOf("=");
    if (split === -1 || part.slice(0, split).trim().toLowerCase() !== name) continue;
    const value = part.slice(split + 1).trim();
    if (!value.startsWith('"')) return value;
    return value.slice(1, value.endsWith('"') ? -1 : undefined).replace(/\\(.)/g, "$1");
  }
  return undefined;
}

type ParsedEntry =
  | [name: string, value: string]
  | [name: string, bytes: Uint8Array<ArrayBuffer>, filename: string, type: string];

/** Parses a multipart/form-data body; throws a TypeError when it is malformed. */
function parseMultipart(host: FetchHost, body: Uint8Array<ArrayBuffer>, boundary: string): ParsedEntry[] {
  const delimiter = host.utf8Encode(`--${boundary}`);
  const headerEnd = host.utf8Encode("\r\n\r\n");
  const invalid = () => new TypeError("Invalid multipart/form-data body");
  let at = indexOfBytes(body, delimiter, 0);
  if (at === -1) throw invalid();
  const entries: ParsedEntry[] = [];
  while (true) {
    at += delimiter.length;
    if (body[at] === 0x2d && body[at + 1] === 0x2d) return entries;
    if (body[at] !== 0x0d || body[at + 1] !== 0x0a) throw invalid();
    const headersAt = at + 2;
    const contentAt = indexOfBytes(body, headerEnd, headersAt);
    if (contentAt === -1) throw invalid();
    const next = indexOfBytes(body, delimiter, contentAt + 4);
    if (next === -1 || next < contentAt + 6 || body[next - 2] !== 0x0d || body[next - 1] !== 0x0a) throw invalid();
    let name: string | undefined, filename: string | undefined, type = "";
    for (const line of host.utf8Decode(body.subarray(headersAt, contentAt)).split("\r\n")) {
      const colon = line.indexOf(":");
      if (colon === -1) throw invalid();
      const field = line.slice(0, colon).trim().toLowerCase(), value = line.slice(colon + 1).trim();
      if (field === "content-disposition") {
        if (!/^form-data\s*(?:;|$)/i.test(value)) throw invalid();
        name = headerParameter(value, "name");
        filename = headerParameter(value, "filename");
      } else if (field === "content-type") {
        type = value;
      }
    }
    if (name === undefined) throw invalid();
    const content = body.slice(contentAt + 4, next - 2);
    entries.push(filename === undefined ? [name, host.utf8Decode(content)] : [name, content, filename, type]);
    at = next;
  }
}

type RequestInit = {
  method?: string; headers?: HeadersInit; body?: StreamInit | null; signal?: AbortSignal | null; duplex?: "half";
  redirect?: RedirectMode; credentials?: "omit" | "same-origin" | "include";
};
type ResponseInit = { status?: number; statusText?: string; headers?: HeadersInit };
export type ResponseData = {
  url: string; status: number; statusText: string; headers: HeaderPairs; redirected: boolean;
};
type Packet = [number, string, unknown];
export type Receiver = (kind: string, payload: unknown) => void;

export type FetchResponse = {
  readonly url: string;
  readonly status: number;
  readonly ok: boolean;
  readonly headers: Headers;
  readonly body: ByteStream | null;
  text(): Promise<string>;
};
type FetchRequest = { readonly url: string };
export type Fetch = (input: string | { toString(): string } | FetchRequest, init?: RequestInit) => Promise<FetchResponse>;
type FetchAPI = {
  Request: new (input: string | { toString(): string }, init?: RequestInit) => FetchRequest;
  Response: new (value?: StreamInit | null, init?: ResponseInit) => FetchResponse;
  Blob: new (parts?: Iterable<BodyInit>, options?: BlobOptions) => NetworkBlob;
  File: new (parts: Iterable<BodyInit>, name: string, options?: BlobOptions & { lastModified?: number }) => NetworkBlob;
  fetch: Fetch;
  fetchSameOrigin: Fetch;
};

export function createFetch(
  host: FetchHost, subscribe: (fn: Receiver) => number, release: (id: number) => void,
  global: Record<PropertyKey, unknown> = {},
): FetchAPI {
  installDisk(host, subscribe, release);
  const { Blob, File } = createBlob(host);
  /** Splits the body between the object and its clone. */
  let splitBody: (owner: Body) => ByteStream | null;
  abstract class Body {
    abstract readonly headers: Headers;
    #body: ByteStream | null;
    static {
      splitBody = owner => {
        if (owner.#body === null) return null;
        if (unusable(owner.#body)) throw new TypeError("Body was already used");
        const [first, second] = tee(readableCore(owner.#body), chunk => chunk.slice());
        owner.#body = wrapReadable(first);
        return wrapReadable(second);
      };
    }
    constructor(body: ByteStream | null) { this.#body = body; }
    get body(): ByteStream | null { return this.#body; }
    get bodyUsed(): boolean { return this.#body !== null && readableCore(this.#body).disturbed; }
    async bytes(): Promise<Bytes> {
      if (this.#body === null) return new Uint8Array();
      if (unusable(this.#body)) throw new TypeError("Body was already used");
      return collect(this.#body);
    }
    async arrayBuffer(): Promise<ArrayBuffer> { return (await this.bytes()).buffer; }
    async text(): Promise<string> { return host.utf8Decode(await this.bytes()).replace(/^\ufeff/, ""); }
    async json(): Promise<unknown> { return JSON.parse(await this.text()); }
    async blob(): Promise<NetworkBlob> {
      return new Blob([await this.bytes()], { type: this.headers.get("content-type") ?? "" });
    }
    async formData(): Promise<FormDataLike> {
      const contentType = this.headers.get("content-type") ?? "";
      const essence = contentType.split(";", 1)[0].trim().toLowerCase();
      const bytes = await this.bytes();
      const FormData = global.FormData as (new () => FormDataLike) | undefined;
      if (typeof FormData !== "function") throw new TypeError("FormData is not available");
      const form = new FormData();
      if (essence === "multipart/form-data") {
        const boundary = headerParameter(contentType, "boundary");
        if (!boundary) throw new TypeError("Invalid multipart/form-data boundary");
        for (const entry of parseMultipart(host, bytes, boundary)) {
          if (entry.length === 2) form.append(entry[0], entry[1]);
          else form.append(entry[0], new File([entry[1]], entry[2], { type: entry[3] }));
        }
      } else if (essence === "application/x-www-form-urlencoded") {
        for (const [name, value] of new URLSearchParams(host.utf8Decode(bytes))) form.append(name, value);
      } else {
        throw new TypeError("Body is not multipart/form-data or application/x-www-form-urlencoded");
      }
      return form;
    }
  }

  /** The data of each request body that did not come as a stream. */
  const requests = new WeakMap<Request, BlobData | null>();
  const requestClone = Symbol("clone Request");
  class Request extends Body {
    readonly url: string;
    readonly method: string;
    readonly headers: Headers;
    readonly signal: AbortSignal;
    readonly redirect: RedirectMode;
    readonly credentials: NonNullable<RequestInit["credentials"]>;

    constructor(input: string | { toString(): string } | Request, init: RequestInit = {}, clone?: typeof requestClone) {
      const original = input instanceof Request ? input : undefined;
      const url = host.parseURL(original?.url ?? String(input));
      if (url === undefined || url.username || url.password) throw new TypeError("Invalid request URL");
      let method = String(init.method ?? original?.method ?? "GET");
      const upper = method.toUpperCase();
      if (!token.test(method) || ["CONNECT", "TRACE", "TRACK"].includes(upper)) throw new TypeError("Invalid request method");
      if (["DELETE", "GET", "HEAD", "OPTIONS", "POST", "PUT"].includes(upper)) method = upper;
      const inherited = original !== undefined && init.body == null;
      const source = inherited ? original.body : init.body;
      if (inherited && source !== null && unusable(source as ByteStream)) throw new TypeError("Request body was already used");
      if (source != null && (method === "GET" || method === "HEAD")) throw new TypeError("GET and HEAD cannot have a body");
      let stream = inherited ? undefined : ownStream(source);
      if (stream !== undefined && init.duplex !== "half") throw new TypeError("A stream body needs duplex: 'half'");
      const extracted = inherited || stream !== undefined ? null : extractBody(host, init.body as BodyInit | null | undefined, global);
      const data = inherited ? requests.get(original)! : extracted?.data ?? null;
      const redirect = init.redirect ?? original?.redirect ?? "follow";
      if (!["follow", "manual", "error"].includes(redirect)) throw new TypeError("Invalid redirect mode");
      const credentials = init.credentials ?? original?.credentials ?? "same-origin";
      if (!["omit", "same-origin", "include"].includes(credentials)) throw new TypeError("Invalid credentials mode");
      const signal = init.signal === null ? undefined : init.signal ?? original?.signal;
      if (signal !== undefined && !(signal instanceof AbortSignal)) throw new TypeError("Invalid request signal");
      if (data !== null) {
        stream = dataStream(data);
        if (inherited && clone !== requestClone) void original.body!.cancel();
      } else if (inherited && source !== null) {
        stream = clone === requestClone ? splitBody(original)! : takeBody(source as ByteStream);
      }
      super(stream ?? null);
      requests.set(this, data);
      this.url = url.href;
      this.method = method;
      this.headers = new Headers(init.headers ?? original?.headers);
      const contentType = extracted?.type;
      if (contentType && !this.headers.has("content-type")) this.headers.set("content-type", contentType);
      this.signal = signal === undefined ? new AbortController().signal : AbortSignal.any([signal]);
      this.redirect = redirect;
      this.credentials = credentials;
    }

    clone(): Request { return new Request(this, {}, requestClone); }
  }

  const internal = Symbol("network Response");
  type InternalResponse = { body: ByteStream | null; data: ResponseData; headers: Headers; type: Response["type"] };
  const responseState = new WeakMap<Response, InternalResponse>();
  class Response extends Body {
    constructor(value?: StreamInit | null, init?: ResponseInit);
    constructor(value: typeof internal, init: InternalResponse);
    constructor(value?: StreamInit | null | typeof internal, init: ResponseInit | InternalResponse = {}) {
      if (value === internal) {
        const state = init as InternalResponse;
        super(state.body);
        responseState.set(this, state);
      } else {
        const options = init as ResponseInit;
        const stream = ownStream(value);
        const extracted = stream === undefined ? extractBody(host, value as BodyInit | null | undefined, global) : null;
        const body = extracted === null ? stream ?? null
          : extracted.data instanceof Uint8Array && blobData(value) === undefined ? buffered(extracted.data) : dataStream(extracted.data);
        const status = Math.trunc(Number(options.status ?? 200));
        if (status < 200 || status > 599 || !Number.isFinite(status)) throw new RangeError("Invalid response status");
        if (body !== null && [204, 205, 304].includes(status)) throw new TypeError("Response status cannot have a body");
        const statusText = String(options.statusText ?? "");
        if (!/^[\t\x20-\x7e\x80-\xff]*$/.test(statusText)) throw new TypeError("Invalid response status text");
        const headers = new Headers(options.headers);
        const contentType = extracted?.type;
        if (contentType && !headers.has("content-type")) headers.set("content-type", contentType);
        super(body);
        responseState.set(this, {
          body, headers, type: "default",
          data: { url: "", status, statusText, redirected: false, headers: [] },
        });
      }
    }
    get url(): string { return responseState.get(this)!.data.url; }
    get status(): number { return responseState.get(this)!.data.status; }
    get statusText(): string { return responseState.get(this)!.data.statusText; }
    get redirected(): boolean { return responseState.get(this)!.data.redirected; }
    get type(): "default" | "basic" | "error" | "opaqueredirect" { return responseState.get(this)!.type; }
    get ok(): boolean { return this.status >= 200 && this.status <= 299; }
    get headers(): Headers { return responseState.get(this)!.headers; }

    clone(): Response {
      const state = responseState.get(this)!;
      return new Response(internal, {
        ...state, body: splitBody(this),
        headers: state.type === "default" ? new Headers(state.headers) : Headers.immutable(state.headers),
      });
    }
    static error(): Response {
      return new Response(internal, {
        body: null, headers: Headers.immutable(), type: "error",
        data: { url: "", status: 0, statusText: "", redirected: false, headers: [] },
      });
    }
    static json(value: unknown, init: ResponseInit = {}): Response {
      const body = JSON.stringify(value);
      if (body === undefined) throw new TypeError("Value cannot be serialized as JSON");
      const headers = new Headers(init.headers);
      if (!headers.has("content-type")) headers.set("content-type", "application/json");
      return new Response(body, { ...init, headers });
    }
    static redirect(url: string, status = 302): Response {
      const parsed = host.parseURL(String(url));
      if (parsed === undefined) throw new TypeError("Invalid redirect URL");
      status = Number(status);
      if (![301, 302, 303, 307, 308].includes(status)) throw new RangeError("Invalid redirect status");
      return new Response(internal, {
        body: null, headers: Headers.immutable({ location: parsed.href }), type: "default",
        data: { url: "", status, statusText: "", redirected: false, headers: [] },
      });
    }
  }

  async function requestResource(frame: boolean, input: string | { toString(): string } | Request, init?: RequestInit): Promise<Response> {
    const request = new Request(input, init);
    request.signal.throwIfAborted();
    // The transport sends a body whole, so one that is still being produced is gathered first.
    const data = requests.get(request) ?? (request.body === null ? undefined : await collect(request.body));
    request.signal.throwIfAborted();
    return new Promise<Response>((resolve, reject) => {
      const { signal } = request;
      let body: Readable<Bytes> | undefined;
      let pulled: (() => void) | undefined;
      const stop = (): void => {
        host.fetchCancel(id);
        release(id);
      };
      const fail = (error: unknown): void => {
        stop();
        reject(error);
        body?.error(error);
      };
      const id = subscribe((kind, payload) => {
        switch (kind) {
          case "headers": {
            const data = payload as ResponseData;
            if (request.method !== "HEAD" && ![0, 204, 205, 304].includes(data.status)) {
              body = byteStream({
                pull() {
                  host.fetchCredit(id, READ_AHEAD);
                  return new Promise<void>(resolve => { pulled = resolve; });
                },
                cancel: stop,
              });
            }
            resolve(new Response(internal, {
              body: body === undefined ? null : wrapReadable(body), data, headers: Headers.immutable(data.headers),
              type: data.status === 0 ? "opaqueredirect" : "basic",
            }));
            break;
          }
          case "chunk":
            body!.enqueue(payload as Bytes);
            pulled?.();
            break;
          case "end":
            stop();
            body?.close();
            break;
          case "error":
            fail(new TypeError("Failed to fetch"));
            break;
        }
      });
      // An abort after the last byte still fails a body that has not been read.
      signal.addEventListener("abort", () => fail(signal.reason), { once: true });
      host.fetchStart(id, request.url, request.method, [...request.headers], data, frame ? "same-origin" : request.redirect,
        request.credentials !== "omit", false);
    });
  }

  return { Request, Response, Blob, File, fetch: (input, init) => requestResource(false, input, init),
    fetchSameOrigin: (input, init) => requestResource(true, input, init) };
}

export type NetworkPacket = Packet;
