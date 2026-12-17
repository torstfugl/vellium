// SPDX-License-Identifier: MIT

import assert from "node:assert/strict";
import test from "node:test";
import { installNative } from "../dist/native.js";

test("window.external carries strings both ways when an app embeds the runtime", () => {
  const sent = [], received = [], errors = [];
  const global = { reportError: error => errors.push(error) };
  const dispatch = installNative(global, {
    nativeInvoke() {},
    externalSend: message => sent.push(message),
  });
  dispatch(["external", "before any callback"]);
  global.external.receiveMessage(() => { throw new Error("first callback"); });
  global.external.receiveMessage(message => received.push(message));
  dispatch(["external", "from the app"]);
  global.external.sendMessage("from the page");
  global.external.sendMessage(42);
  assert.deepEqual(sent, ["from the page", "42"]);
  assert.deepEqual(received, ["from the app"], "one failing callback does not stop the next");
  assert.equal(errors[0].message, "first callback");
  assert.throws(() => global.external.receiveMessage("no"), TypeError);
});

test("window.external is absent in a standalone app", () => {
  const global = {};
  installNative(global, { nativeInvoke() {} });
  assert.equal("external" in global, false);
});
