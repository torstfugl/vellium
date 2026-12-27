// SPDX-License-Identifier: MIT
import { imported } from "./dependency.js";

const color = id => getComputedStyle(document.getElementById(id)).color;
const settle = element => new Promise(resolve => {
  element.onload = () => resolve("load");
  element.onerror = () => resolve("error");
  document.body.append(element);
});

async function firstEvent() {
  const response = await fetch("/events");
  const { value } = await response.body.getReader().read();
  return new TextDecoder().decode(value).trim();
}

async function largeBody() {
  const bytes = new Uint8Array(await (await fetch("/large")).arrayBuffer());
  return `${bytes.length} ${bytes.every((byte, at) => byte === at % 251)}`;
}

async function abortedFetch() {
  const controller = new AbortController();
  const response = fetch("/forever", { signal: controller.signal });
  setTimeout(() => controller.abort(), 100);
  return response.then(() => "answered", error => error.name);
}

// Every listener is in place before anything can finish.
const lazySheet = settle(Object.assign(document.createElement("link"), { rel: "stylesheet", href: "/lazy.css" }));
const privateImage = settle(Object.assign(new Image(), { src: "/private.png" }));
const worker = new Worker("/worker.js", { type: "module" });
const workerReply = new Promise(resolve => { worker.onmessage = event => resolve(event.data); });
localStorage.setItem("kept", "yes");

window.external.receiveMessage(message => window.external.sendMessage(`echo ${message}`));
window.external.sendMessage(JSON.stringify({
  early: globalThis.early,
  served: location.origin.startsWith("http://127.0.0.1:"),
  imported,
  stylesheet: color("text"),
  lazy: await lazySheet,
  lazyStylesheet: color("lazy"),
  image: await privateImage,
  events: await firstEvent(),
  large: await largeBody(),
  aborted: await abortedFetch(),
  worker: await workerReply,
  stored: localStorage.getItem("kept"),
}));
