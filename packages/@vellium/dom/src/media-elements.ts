// SPDX-License-Identifier: MIT
// <video> and <audio>. There is no decoder, so they are what they are in a
// browser that can play none of their sources: they answer that to scripts,
// tell of the error, and show a poster at most.

import {
  attributeChanged, defineElementInterface, exposeInterface, HTMLElement, implementsNode, queueDocumentTask, reflect, resolvedURL, whenInserted,
} from "./document.js";
import { dispatchTrustedEvent, DOMException, Event } from "./events.js";
import { reflectedEvent } from "./handlers.js";
import { constants } from "./interfaces.js";

const token = Symbol("media constructor");
function check(given: unknown): void { if (given !== token) throw new TypeError("Illegal constructor"); }

export class TimeRanges {
  constructor(given: symbol) { check(given); }
  get length(): number { return 0; }
  start(index: number): number { return outside(index, "start"); }
  end(index: number): number { return outside(index, "end"); }
}
function outside(index: number, method: string): never {
  throw new DOMException(`Failed to execute '${method}' on 'TimeRanges': The index provided (${Number(index) >>> 0}) is greater than or equal to the maximum bound (0).`, "IndexSizeError");
}
export class MediaError {
  readonly #message: string;
  constructor(given: symbol, message: string) {
    check(given);
    this.#message = message;
  }
  get code(): number { return 4; }
  get message(): string { return this.#message; }
}
constants(MediaError, { MEDIA_ERR_ABORTED: 1, MEDIA_ERR_NETWORK: 2, MEDIA_ERR_DECODE: 3, MEDIA_ERR_SRC_NOT_SUPPORTED: 4 });

const Network = { NETWORK_EMPTY: 0, NETWORK_IDLE: 1, NETWORK_LOADING: 2, NETWORK_NO_SOURCE: 3 };

type Playback = {
  network: number;
  error: MediaError | null;
  source: string;
  /** Counts the times that a source was looked for, so that an older search stops. */
  search: number;
  paused: boolean;
  promises: ReturnType<typeof Promise.withResolvers<void>>[];
  volume: number;
  muted: boolean | undefined;
  rate: number;
  defaultRate: number;
  time: number;
  preservesPitch: boolean;
};
const playbacks = new WeakMap<HTMLMediaElement, Playback>();
function playbackOf(media: HTMLMediaElement): Playback {
  let state = playbacks.get(media);
  if (state === undefined) {
    playbacks.set(media, state = {
      network: Network.NETWORK_EMPTY, error: null, source: "", search: 0, paused: true, promises: [],
      volume: 1, muted: undefined, rate: 1, defaultRate: 1, time: 0, preservesPitch: true,
    });
  }
  return state;
}

const post = (media: HTMLMediaElement, task: () => void) => queueDocumentTask(media.ownerDocument, task);
function postEvent(media: HTMLMediaElement, type: string): void {
  post(media, () => dispatchTrustedEvent(media, new Event(type)));
}
function reject(state: Playback, message: string, name: string): void {
  for (const { reject } of state.promises.splice(0)) reject(new DOMException(message, name));
}

const sourcesOf = (media: HTMLMediaElement) =>
  [...media.children].filter((child): child is HTMLSourceElement => implementsNode(child, HTMLSourceElement));

/**
 * HTML's "resource selection algorithm". No kind of source plays, so it ends
 * without one before anything is fetched.
 */
function selectSource(media: HTMLMediaElement): void {
  const state = playbackOf(media), search = ++state.search;
  const current = (task: () => void) => () => { if (state.search === search) task(); };
  state.network = Network.NETWORK_NO_SOURCE;
  post(media, current(() => {
    const own = media.hasAttribute("src"), sources = own ? [] : sourcesOf(media);
    if (!own && sources.length === 0) {
      state.network = Network.NETWORK_EMPTY;
      return;
    }
    if (own) {
      const empty = media.getAttribute("src") === "";
      state.source = empty ? "" : media.src;
      state.error = new MediaError(token, empty ? "MEDIA_ELEMENT_ERROR: Empty src attribute" : "MEDIA_ELEMENT_ERROR: Format error");
    }
    postEvent(media, "loadstart");
    // After these a media element waits for more sources, and its promises with it.
    for (const source of sources) post(media, current(() => dispatchTrustedEvent(source, new Event("error"))));
    if (!own) return;
    postEvent(media, "error");
    post(media, current(() => reject(state, "Failed to load because no supported source was found.", "NotSupportedError")));
  }));
}

export class HTMLSourceElement extends HTMLElement {
  get src(): string { return resolvedURL(this, "src"); }
  set src(value: string) { this.setAttribute("src", value); }
}
reflect(HTMLSourceElement.prototype, { type: "type", srcset: "srcset", sizes: "sizes", media: "media" });
defineElementInterface(HTMLSourceElement, "source");
whenInserted("source", source => {
  const media = source.parentElement;
  if (!implementsNode(media, HTMLMediaElement) || media.hasAttribute("src")) return;
  selectSource(media);
});

export class HTMLMediaElement extends HTMLElement {
  declare autoplay: boolean;
  declare loop: boolean;
  declare controls: boolean;
  declare defaultMuted: boolean;
  get src(): string { return resolvedURL(this, "src"); }
  set src(value: string) { this.setAttribute("src", value); }
  get currentSrc(): string { return playbackOf(this).source; }
  get crossOrigin(): string | null {
    const value = this.getAttribute("crossorigin");
    return value === null ? null : value.toLowerCase() === "use-credentials" ? "use-credentials" : "anonymous";
  }
  set crossOrigin(value: string | null) {
    if (value === null) this.removeAttribute("crossorigin");
    else this.setAttribute("crossorigin", value);
  }
  get preload(): string {
    const value = this.getAttribute("preload")?.toLowerCase();
    return value === "none" || value === "auto" ? value : value === "" ? "auto" : "metadata";
  }
  set preload(value: string) { this.setAttribute("preload", value); }
  get networkState(): number { return playbackOf(this).network; }
  get readyState(): number { return 0; }
  get error(): MediaError | null { return playbackOf(this).error; }
  get buffered(): TimeRanges { return new TimeRanges(token); }
  get played(): TimeRanges { return new TimeRanges(token); }
  get seekable(): TimeRanges { return new TimeRanges(token); }
  get seeking(): boolean { return false; }
  get ended(): boolean { return false; }
  get duration(): number { return NaN; }
  get paused(): boolean { return playbackOf(this).paused; }
  /** Kept as where to start, as nothing has loaded. */
  get currentTime(): number { return playbackOf(this).time; }
  set currentTime(value: number) { playbackOf(this).time = finite(value, "currentTime"); }
  get volume(): number { return playbackOf(this).volume; }
  set volume(value: number) {
    value = finite(value, "volume");
    if (value < 0 || value > 1) {
      throw new DOMException(`Failed to set the 'volume' property on 'HTMLMediaElement': The volume provided (${value}) is outside the range [0, 1].`, "IndexSizeError");
    }
    const state = playbackOf(this);
    if (state.volume === value) return;
    state.volume = value;
    postEvent(this, "volumechange");
  }
  get muted(): boolean { return playbackOf(this).muted ?? this.hasAttribute("muted"); }
  set muted(value: boolean) {
    const changed = this.muted !== Boolean(value);
    playbackOf(this).muted = Boolean(value);
    if (changed) postEvent(this, "volumechange");
  }
  get playbackRate(): number { return playbackOf(this).rate; }
  set playbackRate(value: number) { this.#setRate("rate", finite(value, "playbackRate")); }
  get defaultPlaybackRate(): number { return playbackOf(this).defaultRate; }
  set defaultPlaybackRate(value: number) { this.#setRate("defaultRate", finite(value, "defaultPlaybackRate")); }
  #setRate(name: "rate" | "defaultRate", value: number): void {
    const state = playbackOf(this);
    if (state[name] === value) return;
    state[name] = value;
    postEvent(this, "ratechange");
  }
  get preservesPitch(): boolean { return playbackOf(this).preservesPitch; }
  set preservesPitch(value: boolean) { playbackOf(this).preservesPitch = Boolean(value); }

  canPlayType(_type: string): "" {
    if (arguments.length === 0) throw new TypeError("Failed to execute 'canPlayType' on 'HTMLMediaElement': 1 argument required, but only 0 present.");
    return "";
  }
  load(): void {
    const state = playbackOf(this);
    if (state.network !== Network.NETWORK_EMPTY) {
      postEvent(this, "emptied");
      reject(state, "The play() request was interrupted by a new load request.", "AbortError");
      state.paused = true;
      state.time = 0;
    }
    state.error = null;
    state.rate = state.defaultRate;
    selectSource(this);
  }
  play(): Promise<void> {
    const state = playbackOf(this);
    if (state.error !== null) return Promise.reject(new DOMException("The element has no supported sources.", "NotSupportedError"));
    const promise = Promise.withResolvers<void>();
    state.promises.push(promise);
    if (state.network === Network.NETWORK_EMPTY) selectSource(this);
    if (state.paused) {
      state.paused = false;
      postEvent(this, "play");
      postEvent(this, "waiting");
    }
    return promise.promise;
  }
  pause(): void {
    const state = playbackOf(this);
    if (state.network === Network.NETWORK_EMPTY) selectSource(this);
    if (state.paused) return;
    state.paused = true;
    const promises = state.promises.splice(0);
    postEvent(this, "timeupdate");
    postEvent(this, "pause");
    post(this, () => {
      for (const { reject } of promises) reject(new DOMException("The play() request was interrupted by a call to pause().", "AbortError"));
    });
  }

  override [attributeChanged](name: string, oldValue?: string | null): void {
    super[attributeChanged](name, oldValue);
    if (name === "src" && this.hasAttribute("src")) this.load();
  }
}
function finite(value: number, name: string): number {
  value = Number(value);
  if (Number.isFinite(value)) return value;
  throw new TypeError(`Failed to set the '${name}' property on 'HTMLMediaElement': The provided double value is non-finite.`);
}
reflect(HTMLMediaElement.prototype, { autoplay: "autoplay", loop: "loop", controls: "controls", defaultMuted: "muted" }, true);
constants(HTMLMediaElement, { ...Network, HAVE_NOTHING: 0, HAVE_METADATA: 1, HAVE_CURRENT_DATA: 2, HAVE_FUTURE_DATA: 3, HAVE_ENOUGH_DATA: 4 });
for (const type of ["abort", "canplay", "canplaythrough", "durationchange", "emptied", "ended", "loadeddata", "loadedmetadata", "loadstart", "pause", "play", "playing",
  "progress", "ratechange", "seeked", "seeking", "stalled", "suspend", "timeupdate", "volumechange", "waiting"]) {
  reflectedEvent(HTMLMediaElement.prototype, type);
}

export class HTMLVideoElement extends HTMLMediaElement {
  declare playsInline: boolean;
  declare width: number;
  declare height: number;
  get videoWidth(): number { return 0; }
  get videoHeight(): number { return 0; }
  get poster(): string { return resolvedURL(this, "poster"); }
  set poster(value: string) { this.setAttribute("poster", value); }
}
reflect(HTMLVideoElement.prototype, { playsInline: "playsinline" }, true);
for (const name of ["width", "height"]) {
  Object.defineProperty(HTMLVideoElement.prototype, name, {
    configurable: true, enumerable: true,
    get(this: HTMLElement) { return Number(this.getAttribute(name)?.match(/^[\t\n\f\r ]*\+?(\d+)/)?.[1] ?? 0); },
    set(this: HTMLElement, value: unknown) { this.setAttribute(name, String(Number(value) >>> 0)); },
  });
}
export class HTMLAudioElement extends HTMLMediaElement {}
for (const type of [HTMLMediaElement, TimeRanges, MediaError]) {
  Object.defineProperty(type.prototype, Symbol.toStringTag, { value: type.name, configurable: true });
  exposeInterface(type);
}
defineElementInterface(HTMLVideoElement, "video");
defineElementInterface(HTMLAudioElement, "audio");
