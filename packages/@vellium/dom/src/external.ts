// SPDX-License-Identifier: MIT

// `window.external` carries strings between a page and the app that embeds the
// runtime. Photino and other webview shells use the same two methods.

type Callback = (message: string) => void;

/** Returns the function that delivers the app's messages to the page. */
export function installExternal(
  global: Record<PropertyKey, unknown>, send: (message: string) => void, report: (error: unknown) => void,
): Callback {
  const callbacks = new Set<Callback>();
  const external = Object.freeze({
    sendMessage(message: string): void { send(String(message)); },
    receiveMessage(callback: Callback): void {
      if (typeof callback !== "function") throw new TypeError("receiveMessage needs a function");
      callbacks.add(callback);
    },
  });
  Object.defineProperty(global, "external", { value: external, enumerable: true, writable: true, configurable: true });
  return message => {
    for (const callback of [...callbacks]) {
      try {
        callback(message);
      } catch (error) {
        report(error);
      }
    }
  };
}
