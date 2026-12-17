// SPDX-License-Identifier: MIT
import "prosemirror-view/style/prosemirror.css";
import { createRoot } from "react-dom/client";
import { App } from "./App";
import "./styles.css";

const root = document.getElementById("root");
if (!root) {
  throw new Error("Missing #root mount node");
}
createRoot(root).render(<App />);
