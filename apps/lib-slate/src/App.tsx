// SPDX-License-Identifier: MIT
import { useCallback, useMemo, useState } from "react";
import { type BaseEditor, type Descendant, Editor, Element, type NodeEntry, type Range, Text, Transforms, createEditor } from "slate";
import { type HistoryEditor, withHistory } from "slate-history";
import {
  Editable,
  type ReactEditor,
  type RenderElementProps,
  type RenderLeafProps,
  Slate,
  useFocused,
  useSelected,
  useSlate,
  withReact,
} from "slate-react";

type Kind = "paragraph" | "heading" | "quote" | "item" | "mention" | "image";
type Block = { type: Kind; name?: string; children: Leaf[] | (Leaf | Block)[] };
type Mark = "bold" | "italic" | "code";
type Leaf = { text: string; found?: boolean } & Partial<Record<Mark, boolean>>;

declare module "slate" {
  interface CustomTypes {
    Editor: BaseEditor & ReactEditor & HistoryEditor;
    Element: Block;
    Text: Leaf;
  }
}

const text: Descendant[] = [
  { type: "heading", children: [{ text: "A letter" }] },
  { type: "paragraph", children: [{ text: "Plain text with a " }, { text: "bold", bold: true }, { text: " word, some " }, { text: "italic", italic: true }, { text: " and a bit of " }, { text: "code()", code: true }, { text: ". It is long enough to take more than one line of the page." }] },
  { type: "paragraph", children: [{ text: "Ask " }, { type: "mention", name: "ada", children: [{ text: "" }] }, { text: " about the numbers." }] },
  { type: "image", children: [{ text: "" }] },
  { type: "quote", children: [{ text: "A quote of one line" }] },
  { type: "paragraph", children: [{ text: "The end." }] },
];

const withPieces = (editor: Editor) => {
  const { isInline, isVoid } = editor;
  editor.isInline = (element) => element.type === "mention" || isInline(element);
  editor.isVoid = (element) => element.type === "mention" || element.type === "image" || isVoid(element);
  return editor;
};

function Piece({ attributes, children, element }: RenderElementProps) {
  const on = useSelected() && useFocused();
  switch (element.type) {
    case "heading": return <h2 {...attributes}>{children}</h2>;
    case "quote": return <blockquote {...attributes}>{children}</blockquote>;
    case "mention": return <span {...attributes} contentEditable={false} className="mention">@{element.name}{children}</span>;
    case "image": return <div {...attributes}><div contentEditable={false}><div className={on ? "image on" : "image"} /></div>{children}</div>;
    default: return <p {...attributes}>{children}</p>;
  }
}

function Leaves({ attributes, children, leaf }: RenderLeafProps) {
  let inner = children;
  if (leaf.bold) inner = <strong>{inner}</strong>;
  if (leaf.italic) inner = <em>{inner}</em>;
  if (leaf.code) inner = <code>{inner}</code>;
  return <span {...attributes} className={leaf.found ? "found" : undefined}>{inner}</span>;
}

const marked = (editor: Editor, mark: Mark) => Editor.marks(editor)?.[mark] === true;
const toggle = (editor: Editor, mark: Mark) => (marked(editor, mark) ? Editor.removeMark(editor, mark) : Editor.addMark(editor, mark, true));

function MarkButton({ mark }: { mark: Mark }) {
  const editor = useSlate();
  return (
    <button data-testid={mark} aria-pressed={marked(editor, mark)} onMouseDown={(event) => { event.preventDefault(); toggle(editor, mark); }}>
      {mark}
    </button>
  );
}

function QuoteButton() {
  const editor = useSlate();
  return (
    <button data-testid="quote" onMouseDown={(event) => {
      event.preventDefault();
      Transforms.setNodes(editor, { type: "quote" }, { match: (node) => Element.isElement(node) && Editor.isBlock(editor, node) });
    }}>
      quote
    </button>
  );
}

export function App() {
  const editor = useMemo(() => withPieces(withHistory(withReact(createEditor()))), []);
  const [search, setSearch] = useState("");
  const decorate = useCallback(([node, path]: NodeEntry) => {
    const ranges: (Range & { found: boolean })[] = [];
    if (search && Text.isText(node)) {
      for (let at = node.text.indexOf(search); at >= 0; at = node.text.indexOf(search, at + search.length)) {
        ranges.push({ anchor: { path, offset: at }, focus: { path, offset: at + search.length }, found: true });
      }
    }
    return ranges;
  }, [search]);
  return (
    <main>
      <Slate editor={editor} initialValue={text}>
        <div className="tools">
          <MarkButton mark="bold" /><MarkButton mark="italic" /><MarkButton mark="code" /><QuoteButton />
          <input data-testid="search" placeholder="Search" value={search} onChange={(event) => setSearch(event.target.value)} />
        </div>
        <Editable
          className="editor"
          data-testid="editor"
          decorate={decorate}
          renderElement={Piece}
          renderLeaf={Leaves}
          onKeyDown={(event) => {
            const mark = event.ctrlKey ? ({ b: "bold", i: "italic", e: "code" } as const)[event.key] : undefined;
            if (!mark) return;
            event.preventDefault();
            toggle(editor, mark);
          }}
        />
      </Slate>
    </main>
  );
}
