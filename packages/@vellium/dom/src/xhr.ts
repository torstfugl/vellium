// SPDX-License-Identifier: MIT

// XMLHttpRequest over the network packets that fetch uses, so hosts, cookies
// and redirects go by the same rules. It needs no document, so a worker realm
// installs it too.

import { dataSize } from "./disk.js";
import type { BlobData } from "./disk.js";
import { dispatchTrustedEvent, DOMException, Event, EventTarget, ProgressEvent, runDispatchTask } from "./events.js";
import { extractBody, Headers, networkURL, READ_AHEAD, token } from "./fetch.js";
import type { BodyInit, FetchHost, NetworkBlob, Receiver, ResponseData } from "./fetch.js";
import { reflectedEvent } from "./handlers.js";
import { webInterfaces } from "./interfaces.js";

type Bytes = Uint8Array<ArrayBuffer>;
export type SyncResult = [response: ResponseData, body: Bytes];
export type XHRHost = FetchHost & {
  /** `fetchStart` on the calling thread, with a time limit in milliseconds. Only a worker's host has it. */
  fetchSync?(...request: [...Parameters<Required<FetchHost>["fetchStart"]>, timeout: number]): SyncResult | "timeout" | undefined;
};
type Realm = {
  setTimeout(callback: () => void, delay: number): number;
  clearTimeout(id: number): void;
  TextDecoder: new (label?: string) => { decode(bytes?: Uint8Array, options?: { stream?: boolean }): string };
  Blob: new (parts: BodyInit[], options: { type: string }) => NetworkBlob;
};
type Markup = { contentType: string; documentElement: { outerHTML: string } | null; getElementsByTagName(name: string): { length: number } };
/** What only a realm with a document has. */
export type DocumentTypes = {
  Document: Function;
  DOMParser: new () => { parseFromString(text: string, type: string): Markup };
  serializeXML(node: object): string;
};
type ResponseType = "" | "arraybuffer" | "blob" | "document" | "json" | "text";
const responseTypes: readonly string[] = ["", "arraybuffer", "blob", "document", "json", "text"];
const STATES = { UNSENT: 0, OPENED: 1, HEADERS_RECEIVED: 2, LOADING: 3, DONE: 4 } as const;

/** Chromium's least time between two progress events. */
const PROGRESS_EVERY = 50;

const refusedHeaders = new Set(["accept-charset", "accept-encoding", "access-control-request-headers", "access-control-request-method",
  "access-control-request-private-network", "connection", "content-length", "cookie", "cookie2", "date", "dnt", "expect", "host", "keep-alive",
  "origin", "referer", "set-cookie", "te", "trailer", "transfer-encoding", "upgrade", "via"]);

function refused(name: string, value: string): boolean {
  return refusedHeaders.has(name) || name.startsWith("proxy-") || name.startsWith("sec-") ||
    ["x-http-method", "x-http-method-override", "x-method-override"].includes(name) && /(?:^|,)[\t ]*(?:connect|trace|track)[\t ]*(?:,|$)/i.test(value);
}

type MimeType = { essence: string; charset: string | undefined };

function mimeType(text: string | null | undefined): MimeType | undefined {
  const match = /^[\t\n\r ]*([!#$%&'*+.^_`|~\w-]+\/[!#$%&'*+.^_`|~\w-]+)[\t\n\r ]*(?:;|$)/.exec(text ?? "");
  if (match === null) return undefined;
  const charset = /;[\t\n\r ]*charset=(?:"((?:[^"\\]|\\.)*)"?|([^;]*))/i.exec(text!);
  return { essence: match[1].toLowerCase(), charset: charset?.[1]?.replace(/\\(.)/g, "$1") ?? charset?.[2].trim() };
}

const isXML = ({ essence }: MimeType) => /^(?:text|application)\/xml$|\+xml$/.test(essence);

/** Collects the chunks of a body. */
class Received {
  #chunks: Bytes[] = [];
  length = 0;
  push(chunk: Bytes): void {
    this.#chunks.push(chunk);
    this.length += chunk.length;
  }
  bytes(): Bytes {
    if (this.#chunks.length !== 1) {
      const whole = new Uint8Array(this.length);
      let at = 0;
      for (const chunk of this.#chunks) {
        whole.set(chunk, at);
        at += chunk.length;
      }
      this.#chunks = [whole];
    }
    return this.#chunks[0];
  }
}

export function createXMLHttpRequest(
  global: Record<PropertyKey, unknown>, host: XHRHost, subscribe: (fn: Receiver) => number, release: (id: number) => void,
  types: DocumentTypes | undefined,
): Record<"XMLHttpRequest" | "XMLHttpRequestUpload" | "XMLHttpRequestEventTarget", Function> {
  const realm = global as unknown as Realm;
  const secret = Symbol("XMLHttpRequest constructor");

  class XMLHttpRequestEventTarget extends EventTarget {
    constructor(given: typeof secret) {
      if (given !== secret) throw new TypeError("Illegal constructor");
      super();
    }
  }
  class XMLHttpRequestUpload extends XMLHttpRequestEventTarget {}
  const listened = new WeakSet<EventTarget>();
  // Whether the page follows the upload decides which events a request has.
  Object.defineProperty(XMLHttpRequestUpload.prototype, "addEventListener", {
    configurable: true, enumerable: true, writable: true,
    value: { addEventListener(this: EventTarget, ...args: Parameters<EventTarget["addEventListener"]>) {
      EventTarget.prototype.addEventListener.apply(this, args);
      if (args[1] != null) listened.add(this);
    } }.addEventListener,
  });

  function failure(method: string, message: string, name: string): DOMException {
    return new DOMException(`Failed to execute '${method}' on 'XMLHttpRequest': ${message}`, name);
  }
  function setFailure(property: string, message: string, name = "InvalidStateError"): DOMException {
    return new DOMException(`Failed to set the '${property}' property on 'XMLHttpRequest': ${message}`, name);
  }

  class XMLHttpRequest extends XMLHttpRequestEventTarget {
    static readonly UNSENT = STATES.UNSENT;
    static readonly OPENED = STATES.OPENED;
    static readonly HEADERS_RECEIVED = STATES.HEADERS_RECEIVED;
    static readonly LOADING = STATES.LOADING;
    static readonly DONE = STATES.DONE;
    #state: number = STATES.UNSENT;
    #upload = new XMLHttpRequestUpload(secret);
    #async = true;
    #method = "GET";
    #url = "";
    #headers = new Headers();
    #sending = false;
    #timeout = 0;
    #timer: number | undefined;
    #sentAt = 0;
    #credentials = false;
    #responseType: ResponseType = "";
    #mimeOverride: MimeType | undefined;
    /** What stops the network, while it runs. */
    #stop: (() => void) | undefined;
    #response: ResponseData | undefined;
    #responseHeaders = new Headers();
    #failed = false;
    #received = new Received();
    #text = "";
    #decoder: InstanceType<Realm["TextDecoder"]> | undefined;
    #result: { value: unknown } | undefined;
    #uploading = false;
    #uploadSize = 0;
    #progressAt = 0;
    #progressTimer: number | undefined;
    #progressed = false;

    constructor() { super(secret); }

    get readyState(): number { return this.#state; }
    get upload(): XMLHttpRequestUpload { return this.#upload; }
    get status(): number { return this.#response?.status ?? 0; }
    get statusText(): string { return this.#response?.statusText ?? ""; }
    get responseURL(): string { return this.#response?.url.split("#", 1)[0] ?? ""; }

    get timeout(): number { return this.#timeout; }
    set timeout(value: number) {
      if (!this.#async && types !== undefined) {
        throw setFailure("timeout", "Timeouts cannot be set for synchronous requests made from a document.", "InvalidAccessError");
      }
      this.#timeout = Number(value) >>> 0;
      if (this.#stop !== undefined) this.#startTimer();
    }
    get withCredentials(): boolean { return this.#credentials; }
    set withCredentials(value: boolean) {
      if (this.#state > STATES.OPENED || this.#sending) {
        throw setFailure("withCredentials", "The value may only be set if the object's state is UNSENT or OPENED.");
      }
      this.#credentials = Boolean(value);
    }
    get responseType(): ResponseType { return this.#responseType; }
    set responseType(value: ResponseType) {
      if (!responseTypes.includes(value = String(value) as ResponseType)) return;
      if (value === "document" && types === undefined) return;
      if (this.#state >= STATES.LOADING) {
        throw setFailure("responseType", "The response type cannot be set if the object's state is LOADING or DONE.");
      }
      if (!this.#async && types !== undefined) {
        throw setFailure("responseType", "The response type cannot be changed for synchronous requests made from a document.", "InvalidAccessError");
      }
      this.#responseType = value;
    }

    open(method: string, url: string, async = true, user: string | null = null, password: string | null = null): void {
      if (arguments.length < 2) {
        throw new TypeError(`Failed to execute 'open' on 'XMLHttpRequest': 2 arguments required, but only ${arguments.length} present.`);
      }
      method = String(method);
      if (!token.test(method)) throw failure("open", `'${method}' is not a valid HTTP method.`, "SyntaxError");
      const upper = method.toUpperCase();
      if (["CONNECT", "TRACE", "TRACK"].includes(upper)) throw failure("open", `'${method}' HTTP method is unsupported.`, "SecurityError");
      const parsed = host.parseURL(String(url));
      if (parsed === undefined) throw failure("open", "Invalid URL", "SyntaxError");
      if (!async && types !== undefined && (this.#timeout !== 0 || this.#responseType !== "")) {
        throw failure("open", this.#timeout !== 0 ? "Synchronous requests must not set a timeout."
          : "Synchronous requests from a document must not set a response type.", "InvalidAccessError");
      }
      this.#terminate();
      this.#method = ["DELETE", "GET", "HEAD", "OPTIONS", "POST", "PUT"].includes(upper) ? upper : method;
      this.#headers = new Headers();
      user ??= decodeURIComponent(parsed.username);
      password ??= decodeURIComponent(parsed.password);
      this.#url = networkURL(parsed);
      if (user !== "" || password !== "") {
        this.#headers.set("authorization", `Basic ${host.base64Encode!(host.utf8Encode(`${user}:${password}`), false)}`);
      }
      this.#async = Boolean(async);
      this.#sending = this.#uploading = false;
      this.#clearResponse(false);
      if (this.#state !== STATES.OPENED) this.#changeState(STATES.OPENED);
    }

    setRequestHeader(name: string, value: string): void {
      if (arguments.length < 2) {
        throw new TypeError(`Failed to execute 'setRequestHeader' on 'XMLHttpRequest': 2 arguments required, but only ${arguments.length} present.`);
      }
      if (this.#state !== STATES.OPENED || this.#sending) {
        throw failure("setRequestHeader", "The object's state must be OPENED.", "InvalidStateError");
      }
      name = String(name);
      value = String(value).replace(/^[\t\n\r ]+|[\t\n\r ]+$/g, "");
      if (!token.test(name)) throw failure("setRequestHeader", `'${name}' is not a valid HTTP header field name.`, "SyntaxError");
      if (/[\0\r\n\u0100-\uffff]/.test(value)) throw failure("setRequestHeader", `'${value}' is not a valid HTTP header field value.`, "SyntaxError");
      if (!refused(name.toLowerCase(), value)) this.#headers.append(name, value);
    }

    send(body: unknown = null): void {
      if (this.#state !== STATES.OPENED || this.#sending) throw failure("send", "The object's state must be OPENED.", "InvalidStateError");
      const data = this.#method === "GET" || this.#method === "HEAD" || body === null ? undefined : this.#encode(body);
      const upload = this.#upload, followed = listened.has(upload);
      this.#clearResponse(false);
      this.#uploadSize = data === undefined ? 0 : dataSize(data);
      this.#uploading = data !== undefined;
      this.#sending = true;
      if (!this.#async) {
        this.#sendSync(data);
        return;
      }
      this.#progress(this, "loadstart", 0, 0);
      if (this.#uploading && followed) this.#progress(upload, "loadstart", 0, this.#uploadSize);
      if (this.#state !== STATES.OPENED || !this.#sending) return;
      const id = subscribe((kind, payload) => runDispatchTask(() => this.#packet(id, kind, payload, followed)));
      this.#stop = () => {
        host.fetchCancel(id);
        release(id);
      };
      this.#sentAt = Date.now();
      this.#startTimer();
      host.fetchStart(id, this.#url, this.#method, [...this.#headers], data, "follow", true, followed && this.#uploading);
    }

    abort(): void {
      const running = this.#sending || this.#state === STATES.HEADERS_RECEIVED || this.#state === STATES.LOADING;
      this.#terminate();
      if (running && this.#state !== STATES.DONE) this.#fail("abort");
      if (this.#state === STATES.DONE) {
        this.#state = STATES.UNSENT;
        this.#clearResponse(true);
      }
    }

    getResponseHeader(name: string): string | null {
      name = String(name);
      return token.test(name) ? this.#responseHeaders.get(name) : null;
    }
    getAllResponseHeaders(): string {
      return Array.from(this.#responseHeaders, ([name, value]) => `${name}: ${value}\r\n`).join("");
    }
    overrideMimeType(mime: string): void {
      if (this.#state >= STATES.LOADING) {
        throw failure("overrideMimeType", "MimeType cannot be overridden when the state is LOADING or DONE.", "InvalidStateError");
      }
      this.#mimeOverride = mimeType(String(mime)) ?? { essence: "application/octet-stream", charset: undefined };
    }

    get responseText(): string {
      if (this.#responseType !== "" && this.#responseType !== "text") {
        throw new DOMException(`Failed to read the 'responseText' property from 'XMLHttpRequest': The value is only accessible if the object's 'responseType' is '' or 'text' (was '${this.#responseType}').`, "InvalidStateError");
      }
      return this.#state >= STATES.LOADING && !this.#failed ? this.#text : "";
    }
    get response(): unknown {
      const type = this.#responseType;
      if (type === "" || type === "text") return this.responseText;
      if (this.#state !== STATES.DONE || this.#failed) return null;
      // Each read parses JSON again, as in Chromium.
      if (type === "json") return this.#parse(type);
      this.#result ??= { value: this.#parse(type) };
      return this.#result.value;
    }

    /** The type that the response is read as. */
    #mime(): MimeType {
      return this.#mimeOverride ?? mimeType(this.#responseHeaders.get("content-type")) ?? { essence: "text/xml", charset: undefined };
    }
    #textDecoder(): InstanceType<Realm["TextDecoder"]> {
      const charset = this.#mimeOverride?.charset ?? mimeType(this.#responseHeaders.get("content-type"))?.charset;
      try { return new realm.TextDecoder(charset || "utf-8"); }
      catch { return new realm.TextDecoder("utf-8"); }
    }

    #parse(type: Exclude<ResponseType, "" | "text">): unknown {
      const bytes = this.#received.bytes();
      switch (type) {
        case "arraybuffer": return bytes.slice().buffer;
        case "blob": return new realm.Blob([bytes], { type: this.#mime().essence });
        case "json":
          try { return bytes.length === 0 ? null : JSON.parse(new realm.TextDecoder("utf-8").decode(bytes)); }
          catch { return null; }
        case "document": return this.#document(true);
      }
    }
    #document(html: boolean): unknown {
      const mime = this.#mime();
      if (types === undefined || this.#received.length === 0 || !isXML(mime) && !(html && mime.essence === "text/html")) return null;
      const known = ["application/xhtml+xml", "application/xml", "image/svg+xml", "text/html", "text/xml"].includes(mime.essence);
      const parsed = new types.DOMParser().parseFromString(this.#textDecoder().decode(this.#received.bytes()), known ? mime.essence : "application/xml");
      return mime.essence !== "text/html" && parsed.getElementsByTagName("parsererror").length !== 0 ? null : parsed;
    }
    /** For `responseXML`, which only a document's realm has. */
    static xml(request: XMLHttpRequest): unknown {
      const type = request.#responseType;
      if (type === "document") return request.response;
      if (type !== "") {
        throw new DOMException(`Failed to read the 'responseXML' property from 'XMLHttpRequest': The value is only accessible if the object's 'responseType' is '' or 'document' (was '${type}').`, "InvalidStateError");
      }
      if (request.#state !== STATES.DONE || request.#failed) return null;
      request.#result ??= { value: request.#document(false) };
      return request.#result.value;
    }

    #encode(body: unknown): BlobData {
      const given = this.#headers.get("content-type");
      let implied: string, data: BlobData, text = typeof body === "string" || body instanceof String;
      if (types !== undefined && body instanceof types.Document) {
        const { contentType, documentElement } = body as unknown as Markup;
        const markup = contentType === "text/html" ? `<!DOCTYPE html>${documentElement?.outerHTML ?? ""}` : types.serializeXML(body);
        data = host.utf8Encode(markup);
        implied = `${contentType === "text/html" ? "text/html" : "application/xml"};charset=UTF-8`;
        text = true;
      } else {
        ({ data, type: implied } = extractBody(host, body as BodyInit, global)!);
      }
      if (given === null) {
        if (implied) this.#headers.set("content-type", implied);
      } else if (text && mimeType(given)?.charset?.toLowerCase() !== "utf-8") {
        // The text is sent as UTF-8, whatever the page said.
        this.#headers.set("content-type", given.replace(/(;[\t ]*charset=)(?:"[^"]*"|[^;]*)/gi, "$1UTF-8"));
      }
      return data;
    }

    #sendSync(data: BlobData | undefined): void {
      const result = host.fetchSync?.(0, this.#url, this.#method, [...this.#headers], data, "follow", true, false, this.#timeout);
      this.#sending = this.#uploading = false;
      this.#state = STATES.DONE;
      if (!Array.isArray(result)) {
        this.#clearResponse(true);
        const timedOut = result === "timeout";
        // A document's thread is also that of the window and may be the one that has to answer, so it is
        // not held. That is what Chromium does where the permissions policy turns `sync-xhr` off.
        throw failure("send", `Failed to load '${this.#url}'${timedOut ? ": The request timed out" : ""}.`, timedOut ? "TimeoutError" : "NetworkError");
      }
      this.#accept(result[0]);
      this.#take(result[1]);
      this.#text += this.#decoder?.decode() ?? "";
      this.#stateChanged();
      this.#progress(this, "load", this.#received.length, this.#total());
      this.#progress(this, "loadend", this.#received.length, this.#total());
    }

    #packet(id: number, kind: string, payload: unknown, followed: boolean): void {
      switch (kind) {
        case "uploaded":
          if (!this.#uploading) return;
          if (payload === this.#uploadSize) this.#uploaded(followed);
          else this.#throttled(() => this.#progress(this.#upload, "progress", payload as number, this.#uploadSize));
          return;
        case "headers":
          if (!this.#uploaded(followed)) return;
          this.#accept(payload as ResponseData);
          this.#changeState(STATES.HEADERS_RECEIVED);
          break;
        case "chunk":
          this.#take(payload as Bytes);
          if (this.#state !== STATES.LOADING) this.#changeState(STATES.LOADING);
          if (this.#state === STATES.LOADING && this.#stop !== undefined) this.#throttled(() => this.#downloaded());
          break;
        case "end":
          this.#finish();
          return;
        case "error":
          this.#terminate();
          this.#fail("error");
          return;
      }
      if (this.#stop !== undefined) host.fetchCredit(id, READ_AHEAD);
    }

    #accept(response: ResponseData): void {
      this.#response = response;
      this.#responseHeaders = new Headers(response.headers);
      this.#received = new Received();
      if (this.#responseType === "" || this.#responseType === "text") this.#decoder = this.#textDecoder();
    }
    #take(chunk: Bytes): void {
      if (this.#decoder === undefined || this.#responseType === "") this.#received.push(chunk);
      else this.#received.length += chunk.length;
      this.#text += this.#decoder?.decode(chunk, { stream: true }) ?? "";
    }

    /** Ends the upload with its last events. False when a listener stopped the request. */
    #uploaded(followed: boolean): boolean {
      if (!this.#uploading) return true;
      const stop = this.#stop;
      this.#dropProgress();
      this.#uploading = false;
      if (followed) {
        for (const type of ["progress", "load", "loadend"]) {
          this.#progress(this.#upload, type, this.#uploadSize, this.#uploadSize);
          if (this.#stop !== stop) return false;
        }
      }
      return true;
    }

    #downloaded(): void {
      // Chromium tells a page that only listens for the state of later parts as well.
      if (this.#progressed) this.#stateChanged();
      if (this.#state !== STATES.LOADING) return;
      this.#progressed = true;
      this.#progress(this, "progress", this.#received.length, this.#total());
    }

    #finish(): void {
      const waiting = this.#progressTimer !== undefined;
      this.#terminate();
      this.#text += this.#decoder?.decode() ?? "";
      this.#sending = false;
      this.#state = STATES.DONE;
      if (waiting) this.#progress(this, "progress", this.#received.length, this.#total());
      if (this.#state === STATES.DONE) this.#stateChanged();
      if (this.#state !== STATES.DONE) return;
      this.#progress(this, "load", this.#received.length, this.#total());
      this.#progress(this, "loadend", this.#received.length, this.#total());
    }

    #fail(type: "abort" | "error" | "timeout"): void {
      const followed = this.#uploading && listened.has(this.#upload);
      this.#uploading = this.#sending = false;
      this.#clearResponse(true);
      this.#changeState(STATES.DONE);
      if (this.#state !== STATES.DONE) return;
      for (const target of followed ? [this.#upload, this] : [this]) {
        for (const each of [type, "loadend"]) this.#progress(target, each, 0, 0);
      }
    }

    #clearResponse(failed: boolean): void {
      this.#failed = failed;
      this.#response = this.#decoder = this.#result = undefined;
      this.#responseHeaders = new Headers();
      this.#received = new Received();
      this.#text = "";
      this.#progressed = false;
      this.#progressAt = 0;
    }

    #terminate(): void {
      this.#dropProgress();
      if (this.#timer !== undefined) realm.clearTimeout(this.#timer);
      this.#timer = undefined;
      const stop = this.#stop;
      this.#stop = undefined;
      stop?.();
    }
    #startTimer(): void {
      if (this.#timer !== undefined) realm.clearTimeout(this.#timer);
      this.#timer = this.#timeout === 0 ? undefined : realm.setTimeout(() => {
        this.#terminate();
        this.#fail("timeout");
      }, Math.max(0, this.#sentAt + this.#timeout - Date.now()));
    }

    /** Runs what tells of progress now, or once enough time has passed since the last. */
    #throttled(tell: () => void): void {
      if (this.#progressTimer !== undefined) realm.clearTimeout(this.#progressTimer);
      const run = () => {
        this.#progressTimer = undefined;
        this.#progressAt = Date.now();
        tell();
      };
      const wait = this.#progressAt + PROGRESS_EVERY - Date.now();
      if (wait <= 0) run();
      else this.#progressTimer = realm.setTimeout(run, wait);
    }
    #dropProgress(): void {
      if (this.#progressTimer !== undefined) realm.clearTimeout(this.#progressTimer);
      this.#progressTimer = undefined;
    }

    #total(): number {
      const length = this.#responseHeaders.get("content-length");
      return length === null || this.#responseHeaders.has("content-encoding") ? 0 : Number(length) || 0;
    }
    #changeState(state: number): void {
      this.#state = state;
      this.#stateChanged();
    }
    #stateChanged(): void { dispatchTrustedEvent(this, new Event("readystatechange")); }
    #progress(target: EventTarget, type: string, loaded: number, total: number): void {
      dispatchTrustedEvent(target, new ProgressEvent(type, { lengthComputable: total !== 0, loaded, total }));
    }
  }
  const { xml } = XMLHttpRequest;
  Reflect.deleteProperty(XMLHttpRequest, "xml");
  if (types !== undefined) {
    Object.defineProperty(XMLHttpRequest.prototype, "responseXML", {
      configurable: true, enumerable: true,
      get: Object.getOwnPropertyDescriptor({ get responseXML() { return xml(this as unknown as XMLHttpRequest); } }, "responseXML")!.get,
    });
  }
  for (const type of ["loadstart", "progress", "abort", "error", "load", "timeout", "loadend"]) reflectedEvent(XMLHttpRequestEventTarget.prototype, type);
  reflectedEvent(XMLHttpRequest.prototype, "readystatechange");
  webInterfaces(XMLHttpRequestEventTarget, XMLHttpRequestUpload, XMLHttpRequest);
  for (const [name, value] of Object.entries(STATES)) {
    for (const target of [XMLHttpRequest, XMLHttpRequest.prototype]) Object.defineProperty(target, name, { value, enumerable: true, writable: false, configurable: false });
  }
  return { XMLHttpRequest, XMLHttpRequestUpload, XMLHttpRequestEventTarget };
}
