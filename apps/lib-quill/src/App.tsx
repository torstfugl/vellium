// SPDX-License-Identifier: MIT
import { useEffect, useRef, useState } from "react";
import Quill from "quill";
import "quill/dist/quill.snow.css";

const toolbar = [
  [{ header: [1, 2, false] }],
  ["bold", "italic", "underline", "strike", "link"],
  [{ color: [] }, { align: [] }],
  [{ list: "ordered" }, { list: "bullet" }, { list: "check" }],
  ["blockquote", "code-block", "clean"],
];

export function App() {
  const place = useRef<HTMLDivElement>(null);
  const [state, setState] = useState("");
  useEffect(() => {
    const host = document.createElement("div");
    place.current!.append(host);
    const quill = new Quill(host, { theme: "snow", modules: { toolbar, history: { delay: 0 } }, placeholder: "Write" });
    quill.setContents([
      { insert: "A title" },
      { insert: "\n", attributes: { header: 1 } },
      { insert: "Plain text with " },
      { insert: "bold", attributes: { bold: true } },
      { insert: " and a " },
      { insert: "link", attributes: { link: "https://example.com" } },
      { insert: " in it, long enough to need a second line in the narrow box of this editor.\nFirst" },
      { insert: "\n", attributes: { list: "ordered" } },
      { insert: "Second" },
      { insert: "\n", attributes: { list: "ordered" } },
      { insert: "Below" },
      { insert: "\n", attributes: { list: "bullet", indent: 1 } },
      { insert: "let a = 1;" },
      { insert: "\n", attributes: { "code-block": true } },
      { insert: "Last line\n" },
    ]);
    quill.history.clear();
    const show = () => setState(`${quill.getLength()} long, at ${JSON.stringify(quill.getSelection())}`);
    quill.on("editor-change", show);
    show();
    return () => place.current?.replaceChildren();
  }, []);
  return (
    <main>
      <div ref={place} />
      <output>{state}</output>
    </main>
  );
}
