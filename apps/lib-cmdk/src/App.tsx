// SPDX-License-Identifier: MIT
import { useEffect, useState } from "react";
import { Title } from "@radix-ui/react-dialog";
import { Command } from "cmdk";

const groups = {
  Files: ["New file", "Open file", "Save all", "Close window", "Rename file"],
  Edit: ["Undo", "Redo", "Find in files", "Replace in files", "Select all"],
  View: ["Zoom in", "Zoom out", "Toggle sidebar", "Full screen", "Word wrap"],
};

function Items({ onPick }: { onPick: (value: string) => void }) {
  return (
    <Command.List className="list" data-testid="list">
      <Command.Empty className="empty">Nothing found</Command.Empty>
      {Object.entries(groups).map(([heading, names]) => (
        <Command.Group key={heading} heading={heading}>
          {names.map((name) => (
            <Command.Item key={name} onSelect={onPick} disabled={name === "Redo"} data-testid={name} keywords={name === "Zoom in" ? ["larger"] : []}>
              {name}
            </Command.Item>
          ))}
        </Command.Group>
      ))}
    </Command.List>
  );
}

export function App() {
  const [picked, setPicked] = useState("nothing");
  const [open, setOpen] = useState(false);
  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      if (event.key !== "k" || !event.ctrlKey) return;
      event.preventDefault();
      setOpen((old) => !old);
    };
    document.addEventListener("keydown", onKey);
    return () => document.removeEventListener("keydown", onKey);
  }, []);
  return (
    <main>
      <p>Picked: <output data-testid="picked">{picked}</output></p>
      <Command label="Commands" className="command" loop>
        <Command.Input placeholder="Type a command" data-testid="input" />
        <Items onPick={setPicked} />
      </Command>
      <Command.Dialog open={open} onOpenChange={setOpen} label="Palette" overlayClassName="overlay" contentClassName="dialog">
        <Title className="title">Palette</Title>
        <Command.Input placeholder="Search" data-testid="palette" />
        <Items
          onPick={(value) => {
            setPicked(value);
            setOpen(false);
          }}
        />
      </Command.Dialog>
    </main>
  );
}
