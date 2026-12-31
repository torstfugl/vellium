// SPDX-License-Identifier: MIT
// XMLHttpRequest sends, reports and reads as in Chromium: each case logs what
// a page sees of its requests to a server of the test.

import assert from "node:assert/strict";
import fs from "node:fs";
import http from "node:http";
import test from "node:test";
import { gated, inBoth, result } from "./same-page.mjs";

const cors = {
  "access-control-allow-origin": "*", "access-control-allow-headers": "*, authorization, x-one, content-type", "access-control-allow-methods": "*",
  "access-control-expose-headers": "*",
};
const wait = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

/** Answers what the cases ask for. Bodies come in parts that the pauses keep apart. */
async function answer(request, response) {
  const { pathname } = new URL(request.url, "http://server");
  const chunks = [];
  if (request.method === "OPTIONS") {
    response.writeHead(204, cors).end();
    return;
  }
  for await (const chunk of request) chunks.push(chunk);
  const body = Buffer.concat(chunks);
  const send = (type, data, status = 200, headers = {}) =>
    response.writeHead(status, { ...cors, "content-type": type, "content-length": Buffer.byteLength(data), ...headers }).end(data);
  switch (pathname) {
    case "/echo": {
      const { "content-type": type = null, "x-one": one = null, authorization = null, accept } = request.headers;
      send("application/json", JSON.stringify({ method: request.method, type: type?.replace(/boundary=.*/, "boundary"), one, authorization, accept,
        length: body.length, text: body.length < 200 && !type?.startsWith("multipart") ? body.toString() : undefined }));
      break;
    }
    case "/headers": send("text/plain", "xyz", 201, { "x-b": "2", "X-A": ["1", "3"] }); break;
    case "/xml": send("text/xml", "<a><b id='c'>text</b></a>"); break;
    case "/broken.xml": send("application/xml", "<a><b></a>"); break;
    case "/html": send("text/html", "<!doctype html><title>T</title><p>one<p>two"); break;
    case "/latin": send("text/plain; charset=iso-8859-1", Buffer.from([0xe5, 0xe6, 0xf8])); break;
    case "/bom": send("text/plain", Buffer.from("\ufeffbom å")); break;
    case "/json": send("application/json", '{"a":[1,2,3]}'); break;
    case "/empty": send("text/plain", ""); break;
    case "/none": response.writeHead(204, cors).end(); break;
    case "/missing": send("text/plain", "not here", 404); break;
    case "/old": response.writeHead(302, { ...cors, location: "/echo" }).end(); break;
    case "/again": response.writeHead(307, { ...cors, location: "/echo" }).end(); break;
    case "/parts":
      // Chromium holds back what is too short to tell the type by.
      response.writeHead(200, { ...cors, "content-type": "text/plain", "content-length": 15_000 });
      for (const part of ["a", "b", "c"]) {
        response.write(part.repeat(5000));
        await wait(200);
      }
      response.end();
      break;
    case "/unknown":
      response.writeHead(200, { ...cors, "content-type": "text/plain" });
      response.write("a".repeat(5000));
      await wait(200);
      response.end("b".repeat(5000));
      break;
    case "/cut":
      response.writeHead(200, { ...cors, "content-type": "text/plain", "content-length": 9000 });
      response.write("a".repeat(5000));
      await wait(200);
      response.destroy();
      break;
    case "/slow": await wait(1500); send("text/plain", "late"); break;
  }
}

const script = String.raw`
const log = [];
function xhr(name, { upload = false } = {}) {
  const request = new XMLHttpRequest();
  const lines = [];
  log.push([name, lines]);
  const note = (line) => { lines.push(line); };
  const types = ["loadstart", "progress", "load", "abort", "error", "timeout", "loadend"];
  request.onreadystatechange = () => note("state " + request.readyState + " " + request.status + " " + (["", "text"].includes(request.responseType) ? request.responseText.length : request.response === null));
  for (const type of types) {
    const say = (where) => (event) => note(where + type + " " + event.lengthComputable + " " + event.loaded + " " + event.total + " " + request.readyState + " " + event.isTrusted);
    request.addEventListener(type, say(""));
    if (upload) request.upload["on" + type] = say("upload ");
  }
  const ended = new Promise((resolve) => { request.addEventListener("loadend", () => resolve(request)); });
  return { request, note, ended };
}
function attempt(note, what) {
  try { note("ok " + String(what())); }
  catch (error) { note(error.name + ": " + error.message + " " + (error instanceof DOMException)); }
}
async function simple(name, path, { method = "GET", body, type, before = () => {}, after = () => {}, upload } = {}) {
  const { request, note, ended } = xhr(name, { upload });
  request.open(method, server + path);
  if (type !== undefined) request.responseType = type;
  before(request, note);
  request.send(body);
  await ended;
  await after(request, note);
}
const cases = [
  () => simple("get", "/json", { after(request, note) {
    note([request.status, request.statusText, request.responseURL.replace(server, ""), request.responseText, request.response === request.responseText].join());
    attempt(note, () => request.responseXML);
  } }),
  () => simple("headers", "/headers#part", { after(request, note) {
    note(request.getAllResponseHeaders().split("\r\n").filter((line) => /^(x-|content-)/.test(line)).join("|"));
    note([request.getResponseHeader("X-B"), request.getResponseHeader("nope"), request.getResponseHeader("a b"), request.statusText, request.responseURL.replace(server, "")].join());
  } }),
  () => simple("arraybuffer", "/json", { type: "arraybuffer", after(request, note) {
    note([request.response.constructor.name, request.response.byteLength, request.response === request.response].join());
    attempt(note, () => request.responseText);
    attempt(note, () => request.responseXML);
  } }),
  () => simple("blob", "/latin", { type: "blob", async after(request, note) {
    note([request.response.constructor.name, request.response.size, request.response.type, await request.response.text()].join());
  } }),
  () => simple("json", "/json", { type: "json", after(request, note) { note(JSON.stringify(request.response) + (request.response === request.response)); } }),
  () => simple("bad json", "/html", { type: "json", after(request, note) { note(String(request.response)); } }),
  () => simple("xml", "/xml", { after(request, note) {
    note([request.responseXML.querySelector("b").textContent, request.responseXML.contentType, request.responseXML === request.responseXML].join());
  } }),
  () => simple("broken xml", "/broken.xml", { after(request, note) { note(String(request.responseXML)); } }),
  () => simple("html without a type", "/html", { after(request, note) { note(String(request.responseXML)); } }),
  () => simple("document", "/html", { type: "document", after(request, note) {
    note([request.response.title, request.response.querySelectorAll("p").length, request.response === request.responseXML, request.response.contentType].join());
  } }),
  () => simple("charset", "/latin", { after(request, note) { note(request.responseText); } }),
  () => simple("byte order mark", "/bom", { after(request, note) { note(JSON.stringify(request.responseText)); } }),
  () => simple("override", "/latin", { before(request) { request.overrideMimeType("text/xml; charset=windows-1251"); }, after(request, note) {
    note(request.responseText + request.getResponseHeader("content-type"));
    attempt(note, () => request.overrideMimeType("text/plain"));
    attempt(note, () => { request.responseType = "json"; });
  } }),
  () => simple("empty", "/empty", { after(request, note) { note(JSON.stringify(request.response)); } }),
  () => simple("empty buffer", "/empty", { type: "arraybuffer", after(request, note) { note(String(request.response?.byteLength)); } }),
  () => simple("empty json", "/empty", { type: "json", after(request, note) { note(String(request.response)); } }),
  () => simple("no content", "/none", { after(request, note) { note(request.status + request.statusText); } }),
  () => simple("missing", "/missing", { after(request, note) { note(request.status + request.responseText); } }),
  () => simple("head", "/json", { method: "head", after(request, note) { note(request.getResponseHeader("content-length") + request.responseText); } }),
  () => simple("redirect", "/old", { method: "POST", body: "x=1", after(request, note) { note(request.responseURL.replace(server, "") + request.responseText); } }),
  () => simple("redirect with the body", "/again", { method: "POST", body: "x=1", after(request, note) { note(request.responseURL.replace(server, "") + request.responseText); } }),
  () => simple("post", "/echo", { method: "post", body: "some text", upload: true, before(request, note) {
    request.setRequestHeader("X-One", " a ");
    request.setRequestHeader("x-one", "b");
    request.setRequestHeader("Host", "refused");
    attempt(note, () => request.setRequestHeader("a b", "c"));
    attempt(note, () => request.setRequestHeader("x-two", "c\nd"));
  }, after(request, note) { note(request.responseText); } }),
  () => simple("an upload nobody follows", "/echo", { method: "PUT", body: new Uint8Array(1000), after(request, note) { note(request.responseText); } }),
  () => simple("no body", "/echo", { method: "POST", upload: true, after(request, note) { note(request.responseText); } }),
  () => simple("get with a body", "/echo", { body: "ignored", upload: true, after(request, note) { note(request.responseText); } }),
  () => simple("params", "/echo", { method: "POST", body: new URLSearchParams({ a: "1 2" }), after(request, note) { note(request.responseText); } }),
  () => simple("form", "/echo", { method: "POST", body: (() => { const form = new FormData(); form.append("a", "1"); return form; })(),
    after(request, note) { note(JSON.parse(request.responseText).type); } }),
  () => simple("blob body", "/echo", { method: "POST", body: new Blob(["abc"], { type: "text/csv" }), after(request, note) { note(request.responseText); } }),
  () => simple("document body", "/echo", { method: "POST", body: new DOMParser().parseFromString("<a/>", "text/xml"), after(request, note) { note(request.responseText); } }),
  () => simple("charset of a body", "/echo", { method: "POST", body: "å", before(request) { request.setRequestHeader("Content-Type", "text/plain; charset=latin1"); },
    after(request, note) { note(request.responseText); } }),
  () => simple("parts", "/parts"),
  () => simple("parts as json", "/parts", { type: "json" }),
  () => simple("no length", "/unknown"),
  () => simple("cut", "/cut", { after(request, note) { note([request.status, request.responseText, request.getAllResponseHeaders(), request.responseURL].join()); } }),
  () => simple("timeout", "/slow", { method: "POST", body: "x", upload: true, before(request) { request.timeout = 300; }, after(request, note) { note([request.status, request.readyState].join()); } }),
  async () => {
    const { request, note, ended } = xhr("abort", { upload: true });
    request.open("POST", server + "/slow");
    request.send("x");
    setTimeout(() => { request.abort(); note("after " + request.readyState); }, 300);
    await ended;
  },
  async () => {
    const { request, note, ended } = xhr("abort while it loads");
    request.open("GET", server + "/parts");
    request.addEventListener("progress", () => { if (request.readyState === 3) { request.abort(); note("after " + request.readyState + request.responseText); } });
    request.send();
    await ended;
  },
  async () => {
    const { request, note } = xhr("abort after");
    request.open("GET", server + "/json");
    request.send();
    await new Promise((resolve) => request.addEventListener("loadend", resolve));
    request.abort();
    note([request.readyState, request.status, request.responseText].join());
  },
  async () => {
    const { request, note, ended } = xhr("open again");
    request.open("GET", server + "/slow");
    request.send();
    request.open("GET", server + "/json");
    note("again " + request.readyState);
    request.send();
    await ended;
    note(request.responseText);
  },
  async () => {
    const { request, note, ended } = xhr("again from load");
    let first = true;
    request.open("GET", server + "/empty");
    request.addEventListener("load", () => { if (first) { first = false; request.open("GET", server + "/json"); request.send(); } });
    request.send();
    await ended;
    note(request.responseText);
  },
  async () => {
    const { request, note, ended } = xhr("microtasks");
    request.open("GET", server + "/json");
    request.addEventListener("load", () => { queueMicrotask(() => note("microtask")); });
    request.addEventListener("load", () => note("second listener"));
    request.send();
    note("sent");
    await ended;
  },
  async () => {
    const { request, note } = xhr("mistakes");
    attempt(note, () => request.send());
    attempt(note, () => request.setRequestHeader("a", "b"));
    attempt(note, () => request.open("GET"));
    attempt(note, () => request.open("a b", "/"));
    attempt(note, () => request.open("trace", "/"));
    attempt(note, () => request.open("GET", "http://[/"));
    attempt(note, () => { request.responseType = "nonsense"; return JSON.stringify(request.responseType); });
    request.open("GET", server + "/json");
    note([request.withCredentials, request.timeout, request.getAllResponseHeaders(), request.getResponseHeader("a"), request.responseURL].join());
    request.send();
    attempt(note, () => request.send());
    attempt(note, () => { request.withCredentials = true; });
    attempt(note, () => request.setRequestHeader("a", "b"));
    request.abort();
    for (const type of [XMLHttpRequestUpload, XMLHttpRequestEventTarget]) {
      try { new type(); } catch (error) { note(error.name); }
    }
    attempt(note, () => { request.responseType = ""; request.timeout = 5; request.open("GET", "/", false); });
    note([XMLHttpRequest.DONE, request.OPENED, Object.keys(XMLHttpRequest).join(), String(request), String(request.upload), request.upload instanceof XMLHttpRequestEventTarget,
      request.onload, "onprogress" in request.upload, "onreadystatechange" in request.upload].join());
    const names = [];
    for (const name in new XMLHttpRequest()) names.push(name);
    note(names.sort().filter((name) => !/PrivateToken|AttributionReporting|setTrustToken|^when$|EventListener|dispatchEvent/.test(name)).join());
  },
];
(async () => {
  for (const run of cases) await run();
  window.result = log;
})();
`;

/** Where the network splits a body is chance, so of the parts only the kinds of events count. */
const settled = ([name, lines]) => [name, !/^parts|^no length$/.test(name) ? lines : lines.map((line) => line.replace(/^(state 3|progress).*/, "$1"))
  .filter((line, at, all) => all.indexOf(line) === at)];

async function compare(page) {
  const server = http.createServer((request, response) => { answer(request, response).catch(() => {}); });
  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  const origin = `http://127.0.0.1:${server.address().port}`;
  try {
    const [expected, seen] = await inBoth(`<!doctype html><meta charset=utf-8><script>const server = ${JSON.stringify(origin)};</script>${page}`, result, { allow: [origin] });
    assert.ok(expected.length > 0);
    for (const [at, each] of expected.entries()) assert.deepEqual(settled(seen[at]), settled(each));
  } finally {
    server.closeAllConnections();
    server.close();
  }
}

test("XMLHttpRequest reports what Chromium reports", gated, () => compare(`<script>${script}</script>`));

const library = (file) => fs.readFileSync(new URL(`../../../node_modules/${file}`, import.meta.url), "utf8").replaceAll("</script", "<\\/script");

test("axios and jQuery work over XMLHttpRequest", gated, () => compare(`<script>${library("axios/dist/axios.min.js")}</script>
<script>${library("jquery/dist/jquery.min.js")}</script><script>${String.raw`
(async () => {
  const log = [];
  const run = async (name, work) => {
    const lines = [];
    log.push([name, lines]);
    try { lines.push(JSON.stringify(await work((line) => { lines.push(line); })) ?? "undefined"); }
    catch (error) { lines.push([error.name, error.message, error.code, error.response?.status].join()); }
  };
  const client = axios.create({ adapter: "xhr", baseURL: server });
  const shape = ({ data, status, statusText, headers }) => ({ data, status, statusText, type: headers["content-type"] });
  await run("axios get", async () => shape(await client.get("/json", { params: { q: "a b" } })));
  await run("axios post", async () => shape(await client.post("/echo", { a: 1 }, { headers: { "X-One": "1" }, auth: { username: "me", password: "secret" } })));
  await run("axios form", async (note) => {
    const form = new FormData();
    form.append("file", new File(["x".repeat(300)], "a.txt"));
    const { data } = await client.post("/echo", form, { onUploadProgress: ({ loaded, total, progress }) => note([loaded === total, progress].join()) });
    return data.type;
  });
  await run("axios download", async (note) => {
    const { data } = await client.get("/json", { responseType: "arraybuffer", onDownloadProgress: ({ loaded, total }) => note([loaded, total].join()) });
    return data.byteLength;
  });
  await run("axios missing", () => client.get("/missing"));
  await run("axios timeout", () => client.get("/slow", { timeout: 200 }));
  await run("axios cancel", () => {
    const controller = new AbortController();
    setTimeout(() => controller.abort(), 100);
    return client.get("/slow", { signal: controller.signal });
  });
  await run("axios cut", () => client.get("/cut"));
  const ajax = (options) => new Promise((resolve) => jQuery.ajax({ ...options, url: server + options.url,
    complete: (request, status) => resolve([status, request.status, request.statusText, request.getResponseHeader("content-type"), options.seen?.()]) }));
  const read = (options) => { let data; return ajax({ ...options, success: (value) => { data = value; }, seen: () => data?.nodeType ? data.documentElement.nodeName : data }); };
  await run("jquery json", () => read({ url: "/json" }));
  await run("jquery xml", () => read({ url: "/xml" }));
  await run("jquery html", () => read({ url: "/html", dataType: "html" }));
  await run("jquery post", () => read({ url: "/echo", method: "POST", data: { a: [1, 2], b: "å" } }));
  await run("jquery missing", () => read({ url: "/missing" }));
  await run("jquery timeout", () => read({ url: "/slow", timeout: 200 }));
  await run("jquery parse error", () => read({ url: "/html", dataType: "json" }));
  window.result = log;
})();
`}</script>`));

test("a worker can wait for its request", gated, () => compare(`<script>${String.raw`
const work = async (server) => {
  const log = [];
  const run = (name, path, before = () => {}, body) => {
    const request = new XMLHttpRequest(), lines = [];
    for (const type of ["readystatechange", "loadstart", "progress", "load", "error", "timeout", "loadend"]) {
      request.addEventListener(type, (event) => lines.push(type + " " + request.readyState + " " + event.loaded + " " + event.total));
    }
    request.open(body === undefined ? "GET" : "POST", server + path, false);
    before(request);
    try { request.send(body); } catch (error) { lines.push(error.name); }
    let response;
    try { response = request.response?.byteLength ?? request.response; } catch (error) { response = error.name; }
    lines.push([request.status, response, "responseXML" in request].join());
    log.push([name, lines]);
  };
  run("get", "/json");
  run("post", "/echo", (request) => request.setRequestHeader("x-one", "1"), "some text");
  run("buffer", "/json", (request) => { request.responseType = "arraybuffer"; });
  run("document", "/xml", (request) => { request.responseType = "document"; });
  run("missing", "/missing");
  run("cut", "/cut");
  run("timeout", "/slow", (request) => { request.timeout = 200; });
  const url = URL.createObjectURL(new Blob(["from a blob"]));
  server = "";
  run("blob", url);
  postMessage(log);
};
const worker = new Worker(URL.createObjectURL(new Blob(["(" + work + ")(" + JSON.stringify(server) + ")"])));
worker.onmessage = ({ data }) => { window.result = data; };
worker.onerror = (event) => { window.result = [["failed", [event.message]]]; };
`}</script>`));
