// SPDX-License-Identifier: MIT

declare global {
  interface External {
    sendMessage(message: string): void;
    receiveMessage(callback: (message: string) => void): void;
  }
}

export type HostMessage =
  | { type: "state"; maximized: boolean }
  | { type: "echo"; text: string }
  | { type: "confirm-close" };

export function send(message: Record<string, unknown>): void {
  window.external.sendMessage(JSON.stringify(message));
}

/** Calls back for every message from Program.cs, then asks for the window's state. */
export function listen(callback: (message: HostMessage) => void): void {
  window.external.receiveMessage(text => callback(JSON.parse(text) as HostMessage));
  send({ type: "ready" });
}
