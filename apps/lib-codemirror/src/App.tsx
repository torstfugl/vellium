// SPDX-License-Identifier: MIT
import { useEffect, useRef } from "react";
import { basicSetup, EditorView } from "codemirror";
import { javascript } from "@codemirror/lang-javascript";
import { indentWithTab } from "@codemirror/commands";
import { keymap } from "@codemirror/view";

const code = `// Counts the words of a text
export function count(text) {
  const words = new Map();
  for (const word of text.split(" ")) {
    words.set(word, (words.get(word) ?? 0) + 1);
  }
  return words;
}

const result = count("a rose is a rose");
console.log(result.get("rose"));
${Array.from({ length: 200 }, (_, index) => `const value${index} = ${index} * 2;`).join("\n")}
`;

declare global {
  interface Window {
    editor: EditorView;
  }
}

export function App() {
  const host = useRef<HTMLDivElement>(null);
  useEffect(() => {
    const view = new EditorView({
      doc: code,
      extensions: [basicSetup, javascript(), keymap.of([indentWithTab])],
      parent: host.current!,
    });
    window.editor = view;
    return () => view.destroy();
  }, []);
  return <div className="editor" ref={host} data-testid="editor" />;
}
