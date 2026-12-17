// SPDX-License-Identifier: MIT
import { useEffect, useState } from "react";
import { createRoot } from "react-dom/client";
import { listen, send } from "./host";
import "./style.css";

const edges = ["Top", "TopRight", "Right", "BottomRight", "Bottom", "BottomLeft", "Left", "TopLeft"];

function App() {
  const [maximized, setMaximized] = useState(false);
  const [confirming, setConfirming] = useState(false);
  const [greeting, setGreeting] = useState("");
  const [echo, setEcho] = useState("");
  const [text, setText] = useState("");

  useEffect(() => {
    listen(message => {
      if (message.type === "state") setMaximized(message.maximized);
      else if (message.type === "echo") setEcho(message.text);
      else setConfirming(true);
    });
    void fetch("/api/greeting").then(response => response.json()).then(body => setGreeting(body.text));
  }, []);

  return (
    <>
      <header onMouseDown={event => {
        if (event.target === event.currentTarget) send({ type: event.detail === 2 ? "toggle-maximize" : "drag" });
      }}>
        Hello .NET
        <nav>
          <button id="minimize" onClick={() => send({ type: "minimize" })}>Minimize</button>
          <button id="maximize" onClick={() => send({ type: "toggle-maximize" })}>{maximized ? "Restore" : "Maximize"}</button>
          <button id="close" onClick={() => send({ type: "close" })}>Close</button>
        </nav>
      </header>
      <main>
        <h1 id="greeting">{greeting}</h1>
        <form onSubmit={event => { event.preventDefault(); send({ type: "echo", text }); }}>
          <input id="text" value={text} onChange={event => setText(event.target.value)} placeholder="Say something to .NET" />
          <button id="send">Send</button>
        </form>
        <p id="echo">{echo}</p>
        {confirming && <p id="confirm">Press Close again to quit.</p>}
      </main>
      {!maximized && edges.map(edge => (
        <div key={edge} className={`edge ${edge}`} onPointerDown={() => send({ type: "resize", edge })} />
      ))}
    </>
  );
}

createRoot(document.getElementById("root")!).render(<App />);
