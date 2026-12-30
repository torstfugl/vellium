// SPDX-License-Identifier: MIT
import { useState } from "react";
import { Toaster, toast } from "sonner";

let finish = (_: string) => {};

export function App() {
  const [count, setCount] = useState(0);
  const [log, setLog] = useState("");
  const add = (kind: "message" | "success" | "error" | "warning") => () => {
    toast[kind](`Toast ${count + 1}`, {
      description: kind === "error" ? "The file could not be saved, and this text is long enough to take two lines." : undefined,
      onDismiss: ({ title }) => setLog((old) => `${old}[${String(title)} dismissed]`),
    });
    setCount(count + 1);
  };
  return (
    <main>
      {(["message", "success", "error", "warning"] as const).map((kind) => (
        <button key={kind} data-testid={kind} onClick={add(kind)}>{kind}</button>
      ))}
      <button
        data-testid="action"
        onClick={() => toast("Moved to trash", { action: { label: "Undo", onClick: () => setLog((old) => `${old}[undo]`) }, cancel: { label: "Keep", onClick: () => {} } })}
      >
        action
      </button>
      <button
        data-testid="promise"
        onClick={() => toast.promise(new Promise<string>((resolve) => { finish = resolve; }), { loading: "Saving", success: (name) => `${name} saved`, error: "Failed" })}
      >
        promise
      </button>
      <button data-testid="finish" onClick={() => finish("Report")}>finish</button>
      <button data-testid="clear" onClick={() => toast.dismiss()}>clear</button>
      <p data-testid="log">{log}</p>
      <Toaster closeButton richColors duration={600000} position="bottom-right" style={{ fontFamily: "Sans" }} />
    </main>
  );
}
