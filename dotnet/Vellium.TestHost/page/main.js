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

const lazy = Object.assign(document.createElement("link"), { rel: "stylesheet", href: "/lazy.css" });
const image = Object.assign(new Image(), { src: "/private.png" });
const worker = new Worker("/worker.js", { type: "module" });
localStorage.setItem("kept", "yes");

window.external.receiveMessage(message => window.external.sendMessage(`echo ${message}`));
window.external.sendMessage(JSON.stringify({
  early: globalThis.early,
  served: location.origin.startsWith("http://127.0.0.1:"),
  imported,
  stylesheet: color("text"),
  lazy: await settle(lazy),
  lazyStylesheet: color("lazy"),
  image: await settle(image),
  events: await firstEvent(),
  worker: await new Promise(resolve => { worker.onmessage = event => resolve(event.data); }),
  stored: localStorage.getItem("kept"),
}));
