// SPDX-License-Identifier: MIT

import assert from "node:assert/strict";
import test from "node:test";
import { Event, EventTarget } from "@vellium/dom";

// The runtime's `__vellium.callListener` runs a listener and reports what it
// throws from the throw site. A frame that navigates gets a new `__vellium`,
// with its own function, in the same realm, so dispatch must call the one the
// window has now, not the one it had when the module was evaluated.

function host(name, calls) {
  return {
    callListener(listener, receiver, event) {
      calls.push(name);
      listener.call(receiver, event);
    },
  };
}

test("dispatch calls listeners through the window's current __vellium.callListener", () => {
  const before = globalThis.__vellium;
  const calls = [];
  const heard = [];
  try {
    const target = new EventTarget();
    target.addEventListener("ping", () => heard.push("listener"));

    globalThis.__vellium = host("first", calls);
    target.dispatchEvent(new Event("ping"));
    target.dispatchEvent(new Event("ping"));
    // The window gets another host, as a navigated frame does.
    globalThis.__vellium = host("second", calls);
    target.dispatchEvent(new Event("ping"));
    // And a host with no callListener at all falls back to a plain call.
    globalThis.__vellium = {};
    target.dispatchEvent(new Event("ping"));
    globalThis.__vellium = undefined;
    target.dispatchEvent(new Event("ping"));

    assert.deepEqual(calls, ["first", "first", "second"]);
    assert.equal(heard.length, 5, "every dispatch reached the listener");
  } finally {
    if (before === undefined) delete globalThis.__vellium;
    else globalThis.__vellium = before;
  }
});
