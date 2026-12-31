// SPDX-License-Identifier: MIT
import { useEffect, useState } from "react";
import hljs from "highlight.js/lib/core";
import javascript from "highlight.js/lib/languages/javascript";
import "highlight.js/styles/github.css";
import toast, { Toaster } from "react-hot-toast";
import { type CellComponentProps, Grid, List, type RowComponentProps, useDynamicRowHeight, useGridRef, useListRef } from "react-window";
import { createHighlighterCore } from "shiki/core";
import { createJavaScriptRegexEngine } from "shiki/engine/javascript";

hljs.registerLanguage("javascript", javascript);

const code = `// Adds up what is left
export async function total(items, { tax = 0.25 } = {}) {
  let sum = 0;
  for (const item of items) {
    if (!item.price) continue;
    sum += item.price * (1 + tax);
  }
  const text = \`\${sum.toFixed(2)} kr\`;
  return { text, sum, at: new Date(0), ok: /^\\d+/.test(text) };
}`;

const Row = ({ index, style }: RowComponentProps) => <div className="row" style={style}>Row {index}</div>;
const Note = ({ index, style }: RowComponentProps) => <div className="row" style={style}>Note {index}: {"some more words ".repeat(1 + ((index * 5) % 7))}</div>;
const Cell = ({ columnIndex, rowIndex, style }: CellComponentProps) => (
  <div className="cell" style={style}>{rowIndex}, {columnIndex}</div>
);

function Shiki() {
  const [html, setHtml] = useState("");
  useEffect(() => {
    void createHighlighterCore({
      themes: [import("shiki/themes/github-dark.mjs")],
      langs: [import("shiki/langs/javascript.mjs")],
      engine: createJavaScriptRegexEngine(),
    }).then((shiki) => setHtml(shiki.codeToHtml(code, { lang: "javascript", theme: "github-dark" })));
  }, []);
  return <div className="code" data-testid="shiki" data-ready={html !== ""} dangerouslySetInnerHTML={{ __html: html }} />;
}

export function App() {
  const list = useListRef(null);
  const grid = useGridRef(null);
  const heights = useDynamicRowHeight({ defaultRowHeight: 29 });
  return (
    <main>
      <div className="tools">
        <button data-testid="row" onClick={() => list.current?.scrollToRow({ index: 5000, align: "center" })}>Row 5000</button>
        <button data-testid="smooth" onClick={() => list.current?.scrollToRow({ index: 5030, align: "start", behavior: "smooth" })}>Smooth</button>
        <button data-testid="cell" onClick={() => grid.current?.scrollToCell({ rowIndex: 300, columnIndex: 60 })}>Cell 300, 60</button>
        <button data-testid="good" onClick={() => toast.success("Saved", { duration: Infinity })}>Good</button>
        <button data-testid="bad" onClick={() => toast.error("That did not work at all", { duration: Infinity })}>Bad</button>
        <button data-testid="custom" onClick={() => toast((each) => <span>With a <button data-testid="dismiss" onClick={() => toast.dismiss(each.id)}>button</button></span>, { duration: Infinity })}>Own</button>
      </div>
      <List className="box" data-testid="list" listRef={list} rowComponent={Row} rowCount={10_000} rowHeight={29} rowProps={{}} />
      <Grid className="box" data-testid="grid" gridRef={grid} cellComponent={Cell} cellProps={{}} columnCount={100} rowCount={1000} columnWidth={(index) => 60 + (index % 3) * 20} rowHeight={29} />
      <List className="box" data-testid="notes" rowComponent={Note} rowCount={500} rowHeight={heights} rowProps={{}} />
      <pre className="code" data-testid="hljs" dangerouslySetInnerHTML={{ __html: hljs.highlight(code, { language: "javascript" }).value }} />
      <Shiki />
      <Toaster position="bottom-right" />
    </main>
  );
}
