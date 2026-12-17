// SPDX-License-Identifier: MIT

import assert from "node:assert/strict";
import test from "node:test";
import { AbortController } from "../dist/abort.js";
import { createFetch } from "../dist/fetch.js";
import { installStreams } from "../dist/streams/index.js";

/** fetch over a scripted transport: `send` delivers the packets a host would. */
function transport() {
  const calls = [], global = {}, receivers = new Map();
  let next = 0;
  const host = {
    parseURL: input => ({ href: input, username: "", password: "" }),
    utf8Encode: text => new TextEncoder().encode(text),
    utf8Decode: bytes => new TextDecoder().decode(bytes),
    fetchStart: (id, url, method, headers, body) => calls.push(["start", id, body && new TextDecoder().decode(body)]),
    fetchCredit: id => calls.push(["credit", id]),
    fetchCancel: id => calls.push(["cancel", id]),
  };
  installStreams(global, TextDecoder, TextEncoder);
  const api = createFetch(host, receive => (receivers.set(++next, receive), next), id => receivers.delete(id), global);
  Object.assign(global, api);
  const send = (id, kind, payload) => receivers.get(id)?.(kind, payload);
  const head = (id, status = 200) => send(id, "headers", { url: "https://x.test/", status, statusText: "", headers: [], redirected: false });
  return { ...global, calls, send, head, active: () => receivers.size };
}

const bytes = (...values) => Uint8Array.from(values);
const settle = () => new Promise(resolve => setImmediate(resolve));

test("chunks reach a decoding pipe as they arrive, with a character split between them", async () => {
  const { fetch, send, head, TextDecoderStream } = transport();
  const pending = fetch("https://x.test/events");
  await settle();
  head(1);
  const reader = (await pending).body.pipeThrough(new TextDecoderStream()).getReader();
  const first = reader.read();
  await settle();
  send(1, "chunk", bytes(0x61, 0xe2, 0x82));
  assert.deepEqual(await first, { value: "a", done: false });
  const second = reader.read();
  await settle();
  send(1, "chunk", bytes(0xac, 0x0a, 0x0a, 0x62));
  assert.deepEqual(await second, { value: "€\n\nb", done: false });
  send(1, "end");
  assert.deepEqual(await reader.read(), { value: undefined, done: true });
});

test("aborting a live stream cancels the transfer and fails the pending read", async () => {
  const { fetch, head, calls, active, TextDecoderStream } = transport();
  const controller = new AbortController();
  const pending = fetch("https://x.test/events", { signal: controller.signal });
  await settle();
  head(1);
  const reader = (await pending).body.pipeThrough(new TextDecoderStream()).getReader();
  const read = reader.read();
  await settle();
  controller.abort();
  await assert.rejects(read, { name: "AbortError" });
  assert.deepEqual(calls.at(-1), ["cancel", 1]);
  assert.equal(active(), 0);
});

test("canceling a piped reader cancels the transfer", async () => {
  const { fetch, head, calls, active, TextDecoderStream } = transport();
  const pending = fetch("https://x.test/events");
  await settle();
  head(1);
  const reader = (await pending).body.pipeThrough(new TextDecoderStream()).getReader();
  await settle();
  await reader.cancel();
  await settle();
  assert.deepEqual(calls.at(-1), ["cancel", 1]);
  assert.equal(active(), 0);
});

test("a small body that nobody reads still finishes its transfer", async () => {
  const { fetch, send, head, active } = transport();
  const pending = fetch("https://x.test/");
  await settle();
  head(1);
  const response = await pending;
  await settle();
  send(1, "chunk", bytes(0x68, 0x69));
  await settle();
  send(1, "end");
  assert.equal(active(), 0);
  assert.equal(response.bodyUsed, false);
  assert.equal(await response.text(), "hi");
  assert.equal(response.bodyUsed, true);
});

test("an abort fails a body that arrived in full but was not read", async () => {
  const { fetch, send, head } = transport();
  const controller = new AbortController();
  const pending = fetch("https://x.test/", { signal: controller.signal });
  await settle();
  head(1);
  const response = await pending;
  await settle();
  send(1, "chunk", bytes(0x68));
  send(1, "end");
  controller.abort();
  await assert.rejects(response.text(), { name: "AbortError" });
});

test("a lost connection fails the body, and the buffer stays bounded", async () => {
  const { fetch, send, head, calls } = transport();
  const pending = fetch("https://x.test/");
  await settle();
  head(1);
  const response = await pending;
  await settle();
  send(1, "chunk", new Uint8Array(64 * 1024));
  await settle();
  assert.equal(calls.filter(([kind]) => kind === "credit").length, 1);
  const reader = response.body.getReader();
  assert.equal((await reader.read()).value.length, 64 * 1024);
  await settle();
  assert.equal(calls.filter(([kind]) => kind === "credit").length, 2);
  send(1, "error");
  await assert.rejects(reader.read(), TypeError);
});

test("streams work as bodies, and a request stream is sent whole", async () => {
  const { fetch, Request, Response, ReadableStream, calls } = transport();
  const parts = () => ReadableStream.from([bytes(0x6f), bytes(0x6b)]);
  assert.equal(await new Response(parts()).text(), "ok");
  await assert.rejects(new Response(ReadableStream.from(["text"])).text(), TypeError);
  const used = parts();
  used.getReader();
  assert.throws(() => new Response(used), TypeError);

  assert.throws(() => new Request("https://x.test/", { method: "POST", body: parts() }), TypeError);
  const request = new Request("https://x.test/", { method: "POST", body: parts(), duplex: "half" });
  assert.equal(await request.clone().text(), "ok");
  void fetch(request);
  await settle();
  assert.deepEqual(calls[0], ["start", 1, "ok"]);
  assert.equal(request.bodyUsed, true);
});

test("a cloned response reads the same bytes without sharing them", async () => {
  const { Response } = transport();
  const response = new Response("same");
  const clone = response.clone();
  const [{ value: first }, { value: second }] = await Promise.all([response.body.getReader().read(), clone.body.getReader().read()]);
  assert.deepEqual(first, second);
  assert.notEqual(first.buffer, second.buffer);
  assert.throws(() => response.clone(), TypeError);
});

test("byte streams are refused rather than half supported", () => {
  const { ReadableStream, Response } = transport();
  assert.throws(() => new ReadableStream({ type: "bytes" }), TypeError);
  assert.throws(() => new Response("x").body.getReader({ mode: "byob" }), TypeError);
});
