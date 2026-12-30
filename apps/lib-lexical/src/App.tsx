// SPDX-License-Identifier: MIT
import { useEffect } from "react";
import { $createListItemNode, $createListNode, ListItemNode, ListNode } from "@lexical/list";
import { AutoFocusPlugin } from "@lexical/react/LexicalAutoFocusPlugin";
import { LexicalComposer } from "@lexical/react/LexicalComposer";
import { useLexicalComposerContext } from "@lexical/react/LexicalComposerContext";
import { ContentEditable } from "@lexical/react/LexicalContentEditable";
import { LexicalErrorBoundary } from "@lexical/react/LexicalErrorBoundary";
import { HistoryPlugin } from "@lexical/react/LexicalHistoryPlugin";
import { ListPlugin } from "@lexical/react/LexicalListPlugin";
import { RichTextPlugin } from "@lexical/react/LexicalRichTextPlugin";
import { TabIndentationPlugin } from "@lexical/react/LexicalTabIndentationPlugin";
import { $createHeadingNode, HeadingNode, QuoteNode } from "@lexical/rich-text";
import { $setBlocksType } from "@lexical/selection";
import {
  $createParagraphNode,
  $createTextNode,
  $getRoot,
  $getSelection,
  FORMAT_TEXT_COMMAND,
  type LexicalEditor,
  REDO_COMMAND,
  UNDO_COMMAND,
} from "lexical";

declare global {
  interface Window {
    editor: LexicalEditor;
  }
}

function fill() {
  const heading = $createHeadingNode("h2").append($createTextNode("Notes on engines"));
  const paragraph = $createParagraphNode().append(
    $createTextNode("The engine weaves "),
    $createTextNode("algebraic").toggleFormat("bold"),
    $createTextNode(" patterns just as the loom weaves flowers and leaves, and it does so without a pause."),
  );
  const list = $createListNode("bullet");
  for (const text of ["Mill", "Store", "Reader"]) list.append($createListItemNode().append($createTextNode(text)));
  $getRoot().append(heading, paragraph, list, $createParagraphNode());
}

function Toolbar() {
  const [editor] = useLexicalComposerContext();
  useEffect(() => {
    window.editor = editor;
  }, [editor]);
  const block = (create: () => ReturnType<typeof $createHeadingNode> | ReturnType<typeof $createParagraphNode>) => () =>
    editor.update(() => $setBlocksType($getSelection(), create));
  return (
    <div className="tools" onMouseDown={(event) => event.preventDefault()}>
      <button data-testid="bold" onClick={() => editor.dispatchCommand(FORMAT_TEXT_COMMAND, "bold")}>Bold</button>
      <button data-testid="heading" onClick={block(() => $createHeadingNode("h2"))}>Heading</button>
      <button data-testid="paragraph" onClick={block($createParagraphNode)}>Text</button>
      <button data-testid="undo" onClick={() => editor.dispatchCommand(UNDO_COMMAND, undefined)}>Undo</button>
      <button data-testid="redo" onClick={() => editor.dispatchCommand(REDO_COMMAND, undefined)}>Redo</button>
    </div>
  );
}

export function App() {
  return (
    <LexicalComposer
      initialConfig={{
        namespace: "notes",
        editorState: fill,
        nodes: [HeadingNode, QuoteNode, ListNode, ListItemNode],
        theme: { text: { bold: "bold", italic: "italic", underline: "underline" } },
        onError(error) {
          throw error;
        },
      }}
    >
      <Toolbar />
      <div className="frame">
        <RichTextPlugin
          contentEditable={<ContentEditable className="editor" data-testid="editor" aria-placeholder="Write" placeholder={<i>Write</i>} />}
          ErrorBoundary={LexicalErrorBoundary}
        />
      </div>
      <HistoryPlugin delay={0} />
      <ListPlugin />
      <TabIndentationPlugin />
      <AutoFocusPlugin />
    </LexicalComposer>
  );
}
