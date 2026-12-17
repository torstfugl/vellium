// SPDX-License-Identifier: MIT
import { baseKeymap, chainCommands, exitCode, toggleMark } from "prosemirror-commands";
import { history, redo, undo } from "prosemirror-history";
import { keymap } from "prosemirror-keymap";
import { Node } from "prosemirror-model";
import { liftListItem, sinkListItem, splitListItem } from "prosemirror-schema-list";
import { EditorState, type Command } from "prosemirror-state";
import { EditorView } from "prosemirror-view";
import { useEffect, useRef } from "react";
import { schema } from "./schema";

const { nodes, marks } = schema;

const hardBreak: Command = chainCommands(exitCode, (state, dispatch) => {
  dispatch?.(state.tr.replaceSelectionWith(nodes.hard_break.create()).scrollIntoView());
  return true;
});

function createState(doc: Node): EditorState {
  return EditorState.create({
    doc,
    plugins: [
      history(),
      keymap({
        "Mod-z": undo,
        "Mod-y": redo,
        "Mod-b": toggleMark(marks.strong),
        "Mod-i": toggleMark(marks.em),
        "Shift-Enter": hardBreak,
        Enter: splitListItem(nodes.list_item),
        Tab: sinkListItem(nodes.list_item),
        "Shift-Tab": liftListItem(nodes.list_item),
      }),
      keymap(baseKeymap),
    ],
  });
}

declare global {
  interface Window {
    editor: { view: EditorView; load(doc: unknown): void };
  }
}

export function App() {
  const mount = useRef<HTMLDivElement>(null);

  useEffect(() => {
    const empty = nodes.doc.create(null, nodes.paragraph.create());
    const view = new EditorView(mount.current, { state: createState(empty) });
    // The interaction script starts each part from a document of its own.
    window.editor = { view, load: (doc) => view.updateState(createState(Node.fromJSON(schema, doc))) };
    return () => view.destroy();
  }, []);

  return (
    <main className="shell">
      <h1 className="title">ProseMirror</h1>
      <div ref={mount} data-testid="editor" />
    </main>
  );
}
