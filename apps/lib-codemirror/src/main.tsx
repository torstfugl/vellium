// SPDX-License-Identifier: MIT
import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { App } from "./App";
import "./styles.css";

// Libraries measure what they show at once, which a font that comes later would change.
void Promise.all(["14px Sans", "bold 14px Sans", "14px Mono"].map((font) => document.fonts.load(font))).then(() =>
  createRoot(document.getElementById("root")!).render(
    <StrictMode>
      <App />
    </StrictMode>,
  ),
);
