// SPDX-License-Identifier: MIT
// A note app of about 1,500 elements, as a large React app mounts it: small
// components, long class lists, providers, layout effects and observers.
import * as lodash from "lodash-es";
import {
  createContext,
  forwardRef,
  memo,
  useCallback,
  useContext,
  useEffect,
  useId,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  useSyncExternalStore,
} from "react";
import { createRoot } from "react-dom/client";
import { createPortal } from "react-dom";
import { baseKeymap } from "prosemirror-commands";
import { history } from "prosemirror-history";
import { keymap } from "prosemirror-keymap";
import { Schema } from "prosemirror-model";
import { EditorState } from "prosemirror-state";
import { EditorView } from "prosemirror-view";
import { addListNodes } from "prosemirror-schema-list";

// Most of a large bundle is parsed and never run at the start.
globalThis.loadLanguageService = () => import("typescript");
globalThis.loadCollections = () => lodash;

const cn = (...parts) => parts.filter(Boolean).join(" ");
const Theme = createContext(null);
const Sidebar = createContext(null);
const Tooltip = createContext(null);

const PATHS = {
  file: ["M15 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V7Z", "M14 2v4a2 2 0 0 0 2 2h4"],
  folder: ["M20 20a2 2 0 0 0 2-2V8a2 2 0 0 0-2-2h-7.9a2 2 0 0 1-1.69-.9L9.6 3.9A2 2 0 0 0 7.93 3H4a2 2 0 0 0-2 2v13a2 2 0 0 0 2 2Z"],
  chevron: ["m9 18 6-6-6-6"],
  star: ["M11.5 2.3a.5.5 0 0 1 .9 0l2.7 5.4 6 .9a.5.5 0 0 1 .3.9l-4.300 4.200 1 6a.5.5 0 0 1-.8.6L12 17.500l-5.300 2.800a.5.5 0 0 1-.8-.6l1-6-4.300-4.200a.5.5 0 0 1 .3-.9l6-.9z"],
  bold: ["M6 12h9a4 4 0 0 1 0 8H7a1 1 0 0 1-1-1V5a1 1 0 0 1 1-1h7a4 4 0 0 1 0 8"],
  link: ["M10 13a5 5 0 0 0 7.540.54l3-3a5 5 0 0 0-7.070-7.070l-1.720 1.710", "M14 11a5 5 0 0 0-7.540-.54l-3 3a5 5 0 0 0 7.070 7.070l1.710-1.710"],
  more: ["M12 12h.01", "M19 12h.01", "M5 12h.01"],
};

const Icon = memo(
  forwardRef(function Icon({ name, size = 16, className, ...props }, ref) {
    return (
      <svg
        ref={ref}
        xmlns="http://www.w3.org/2000/svg"
        width={size}
        height={size}
        viewBox="0 0 24 24"
        fill="none"
        stroke="currentColor"
        strokeWidth={2}
        strokeLinecap="round"
        strokeLinejoin="round"
        className={cn("lucide", `lucide-${name}`, className)}
        aria-hidden="true"
        {...props}
      >
        {PATHS[name].map((d) => (
          <path d={d} key={d} />
        ))}
      </svg>
    );
  }),
);

const Button = forwardRef(function Button({ variant = "ghost", className, children, ...props }, ref) {
  return (
    <button
      ref={ref}
      type="button"
      data-slot="button"
      data-variant={variant}
      className={cn(
        "inline-flex items-center justify-center gap-2 whitespace-nowrap rounded-md text-sm font-medium transition-colors shrink-0 outline-none disabled:pointer-events-none disabled:opacity-50 focus-visible:ring-2 focus-visible:ring-ring h-8 px-2",
        variant === "ghost" ? "hover:bg-accent hover:text-accent-foreground" : "bg-primary text-primary-foreground shadow-xs",
        className,
      )}
      {...props}
    >
      {children}
    </button>
  );
});

function useMedia(query) {
  const list = useMemo(() => window.matchMedia(query), [query]);
  return useSyncExternalStore(
    useCallback(
      (changed) => {
        list.addEventListener("change", changed);
        return () => list.removeEventListener("change", changed);
      },
      [list],
    ),
    () => list.matches,
  );
}

function useSize(ref) {
  const [size, setSize] = useState(null);
  useLayoutEffect(() => {
    const box = ref.current.getBoundingClientRect();
    setSize({ width: box.width, height: box.height });
    const observer = new ResizeObserver(([entry]) => {
      const { width, height } = entry.contentRect;
      setSize((old) => (old && Math.abs(old.width - width) < 40 && Math.abs(old.height - height) < 40 ? old : { width, height }));
    });
    observer.observe(ref.current);
    return () => observer.disconnect();
  }, [ref]);
  return size;
}

function Hint({ label, children }) {
  const { delay } = useContext(Tooltip);
  const id = useId();
  const [open, setOpen] = useState(false);
  const timer = useRef(0);
  const enter = useCallback(() => {
    timer.current = setTimeout(() => setOpen(true), delay);
  }, [delay]);
  const leave = useCallback(() => {
    clearTimeout(timer.current);
    setOpen(false);
  }, []);
  return (
    <span className="contents" data-state={open ? "open" : "closed"} aria-describedby={open ? id : undefined} onPointerEnter={enter} onPointerLeave={leave}>
      {children}
      {open && createPortal(<div id={id} role="tooltip">{label}</div>, document.body)}
    </span>
  );
}

const NOTES = Array.from({ length: 74 }, (_, i) => ({
  id: `note-${i}`,
  title: ["Meeting notes", "Reading list", "Project plan", "Travel", "Ideas for the garden", "Recipes"][i % 6] + ` ${i}`,
  depth: i % 7 === 0 ? 0 : 1 + (i % 3),
  folder: i % 7 === 0,
  count: (i * 7) % 23,
}));

const TreeItem = memo(function TreeItem({ note, selected, onSelect }) {
  const { width } = useContext(Sidebar);
  const ref = useRef(null);
  useEffect(() => {
    if (selected) ref.current.scrollIntoView({ block: "nearest" });
  }, [selected]);
  return (
    <li role="treeitem" aria-selected={selected} aria-level={note.depth + 1} data-sidebar="menu-item" className="group/menu-item relative">
      <div
        ref={ref}
        data-active={selected}
        style={{ paddingLeft: 8 + note.depth * 12, "--depth": note.depth, maxWidth: width }}
        className="flex w-full items-center gap-2 overflow-hidden rounded-md p-1 text-left text-sm outline-hidden transition-colors hover:bg-sidebar data-[active=true]:bg-accent data-[active=true]:font-medium"
        onClick={() => onSelect(note.id)}
        onKeyDown={(event) => event.key === "Enter" && onSelect(note.id)}
        tabIndex={selected ? 0 : -1}
      >
        {note.folder && <Icon name="chevron" size={12} className="shrink-0 transition-transform" />}
        <Icon name={note.folder ? "folder" : "file"} className="shrink-0 text-muted-foreground" />
        <span className="truncate flex-1">{note.title}</span>
        <span className="ml-auto text-xs tabular-nums text-muted-foreground">{note.count}</span>
      </div>
    </li>
  );
});

function SidebarPanel({ selected, onSelect }) {
  const ref = useRef(null);
  const size = useSize(ref);
  const value = useMemo(() => ({ width: 256 }), []);
  return (
    <Sidebar.Provider value={value}>
      <aside ref={ref} data-wide={size ? size.width > 200 : undefined} className="flex h-full w-64 flex-col border-r bg-sidebar text-sidebar-foreground shrink-0">
        <header className="flex items-center gap-2 p-2">
          <Button className="flex-1 justify-start"><Icon name="star" />Workspace</Button>
          <Button aria-label="More"><Icon name="more" /></Button>
        </header>
        <input type="search" placeholder="Search" aria-label="Search" className="mx-2 h-8 rounded-md border bg-background px-2 text-sm" />
        <ul role="tree" className="flex min-h-0 flex-1 flex-col gap-1 overflow-auto p-2">
          {NOTES.map((note) => (
            <TreeItem key={note.id} note={note} selected={note.id === selected} onSelect={onSelect} />
          ))}
        </ul>
      </aside>
    </Sidebar.Provider>
  );
}

function Toolbar() {
  const compact = useMedia("(max-width: 700px)");
  const reduced = useMedia("(prefers-reduced-motion: reduce)");
  const ref = useRef(null);
  const size = useSize(ref);
  const names = Object.keys(PATHS);
  return (
    <div ref={ref} role="toolbar" data-reduced={reduced} data-width={size ? "known" : "unknown"} className="flex h-10 items-center gap-1 border-b bg-toolbar px-2">
      {Array.from({ length: 24 }, (_, i) => (
        <Hint key={i} label={`Command ${i}`}>
          <Button aria-label={`Command ${i}`} aria-pressed={i === 3} className="size-8">
            <Icon name={names[i % names.length]} />
          </Button>
        </Hint>
      ))}
      {!compact && <span className="ml-auto text-xs text-muted-foreground">Saved just now</span>}
    </div>
  );
}

function Menu({ index }) {
  const [open, setOpen] = useState(false);
  const trigger = useRef(null);
  const id = useId();
  return (
    <div className="relative">
      <Button ref={trigger} id={id} aria-haspopup="menu" aria-expanded={open} onClick={() => setOpen(!open)}>
        <Icon name="more" />
      </Button>
      <div role="menu" aria-labelledby={id} hidden={!open} className="absolute right-0 z-50 min-w-32 rounded-md border bg-popover p-1 text-popover-foreground shadow-md">
        {["Open", "Rename", "Delete"].map((label) => (
          <div role="menuitem" tabIndex={-1} key={label} className="relative flex cursor-default items-center gap-2 rounded-sm px-2 py-1 text-sm outline-hidden select-none focus:bg-accent">
            {label} {index}
          </div>
        ))}
      </div>
    </div>
  );
}

const Card = memo(function Card({ index }) {
  const ref = useRef(null);
  const [seen, setSeen] = useState(false);
  useEffect(() => {
    const observer = new IntersectionObserver(([entry]) => entry.isIntersecting && setSeen(true));
    observer.observe(ref.current);
    return () => observer.disconnect();
  }, []);
  return (
    <article ref={ref} data-seen={seen} className="flex flex-col gap-2 rounded-xl border bg-card p-3 text-card-foreground shadow-sm">
      <div className="flex items-start justify-between gap-2">
        <h3 className="font-bold text-sm leading-none truncate">Card {index}</h3>
        <Menu index={index} />
      </div>
      <p className="text-xs text-muted-foreground">A short summary of the note, with enough words for two or three lines in a card.</p>
      <div className="flex flex-wrap gap-1">
        {["work", "home", "later"].map((tag) => (
          <span key={tag} className="inline-flex items-center rounded-full border px-2 py-0.5 text-xs font-medium bg-tag" style={{ borderColor: "var(--app-tag-border)" }}>
            {tag}
          </span>
        ))}
      </div>
    </article>
  );
});

const nodes = {
  doc: { content: "block+" },
  paragraph: { content: "inline*", group: "block", toDOM: () => ["p", 0] },
  heading: { attrs: { level: { default: 1 } }, content: "inline*", group: "block", toDOM: (node) => [`h${node.attrs.level}`, 0] },
  blockquote: { content: "block+", group: "block", toDOM: () => ["blockquote", 0] },
  code_block: { content: "text*", marks: "", group: "block", code: true, toDOM: () => ["pre", ["code", 0]] },
  text: { group: "inline" },
};
const basic = new Schema({
  nodes,
  marks: {
    strong: { toDOM: () => ["strong", 0] },
    em: { toDOM: () => ["em", 0] },
    code: { toDOM: () => ["code", 0] },
    link: { attrs: { href: {} }, toDOM: (mark) => ["a", { href: mark.attrs.href, rel: "noreferrer" }, 0] },
  },
});
const schema = new Schema({ nodes: addListNodes(basic.spec.nodes, "paragraph block*", "block"), marks: basic.spec.marks });

function documentNode() {
  const text = (value, ...marks) => schema.text(value, marks.map((mark) => (mark === "link" ? schema.mark("link", { href: "https://example.com/" }) : schema.mark(mark))));
  const blocks = [];
  for (let i = 0; i < 12; i++) {
    blocks.push(schema.node("heading", { level: i ? 2 : 1 }, [text(`Section ${i} of the note`)]));
    blocks.push(schema.node("paragraph", null, [text("Some words with "), text("bold", "strong"), text(", "), text("italic", "em"), text(" and "), text("code()", "code"), text(` and then a longer run of text that wraps over a few lines in the editor, block ${i}, followed by `), text("a link", "link"), text(".")]));
    blocks.push(schema.node("bullet_list", null, [0, 1, 2].map((j) => schema.node("list_item", null, [schema.node("paragraph", null, [text(`Item ${j} of list ${i}`)])]))));
    if (i % 3 === 0) blocks.push(schema.node("code_block", null, [text(`const value = ${i};\nconsole.log(value);`)]));
    if (i % 4 === 0) blocks.push(schema.node("blockquote", null, [schema.node("paragraph", null, [text("Words that someone else wrote.")])]));
  }
  return schema.node("doc", null, blocks);
}

function Editor() {
  const ref = useRef(null);
  useLayoutEffect(() => {
    const state = EditorState.create({ doc: documentNode(), plugins: [history(), keymap(baseKeymap)] });
    const view = new EditorView(ref.current, { state, attributes: { class: "editor outline-none", spellcheck: "false", "data-placeholder": "" } });
    return () => view.destroy();
  }, []);
  return <div ref={ref} className="mx-auto w-full max-w-3xl" />;
}

function App() {
  const [selected, select] = useState("note-2");
  const dark = useMedia("(prefers-color-scheme: dark)");
  const theme = useMemo(() => ({ dark }), [dark]);
  const tooltip = useMemo(() => ({ delay: 300 }), []);
  useLayoutEffect(() => {
    document.documentElement.classList.toggle("dark", dark);
  }, [dark]);
  return (
    <Theme.Provider value={theme}>
      <Tooltip.Provider value={tooltip}>
        <div className="flex h-screen w-screen overflow-hidden bg-background text-foreground font-sans antialiased">
          <SidebarPanel selected={selected} onSelect={select} />
          <main className="flex min-w-0 flex-1 flex-col">
            <Toolbar />
            <div className="flex min-h-0 flex-1">
              <section className="min-w-0 flex-1 overflow-auto"><Editor /></section>
              <section className="grid w-80 content-start gap-3 overflow-auto border-l p-3">
                {Array.from({ length: 24 }, (_, i) => <Card key={i} index={i} />)}
              </section>
            </div>
          </main>
        </div>
      </Tooltip.Provider>
    </Theme.Provider>
  );
}

createRoot(document.getElementById("root")).render(<App />);
