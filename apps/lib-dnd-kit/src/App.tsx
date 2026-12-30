// SPDX-License-Identifier: MIT
import { useState } from "react";
import {
  DndContext,
  DragOverlay,
  KeyboardSensor,
  PointerSensor,
  closestCenter,
  closestCorners,
  useDraggable,
  useDroppable,
  useSensor,
  useSensors,
} from "@dnd-kit/core";
import {
  SortableContext,
  arrayMove,
  rectSortingStrategy,
  sortableKeyboardCoordinates,
  useSortable,
  verticalListSortingStrategy,
} from "@dnd-kit/sortable";
import { CSS } from "@dnd-kit/utilities";

function Item({ id, className }: { id: string; className: string }) {
  const { attributes, listeners, setNodeRef, transform, transition, isDragging } = useSortable({ id });
  return (
    <div
      ref={setNodeRef}
      className={className}
      data-testid={id}
      data-dragging={isDragging}
      style={{ transform: CSS.Transform.toString(transform), transition }}
      {...attributes}
      {...listeners}
    >
      {id}
    </div>
  );
}

function useDragSensors() {
  return useSensors(
    useSensor(PointerSensor, { activationConstraint: { distance: 5 } }),
    useSensor(KeyboardSensor, { coordinateGetter: sortableKeyboardCoordinates }),
  );
}

function List() {
  const [items, setItems] = useState(Array.from({ length: 14 }, (_, index) => `Task ${index + 1}`));
  const [active, setActive] = useState<string | null>(null);
  return (
    <DndContext
      sensors={useDragSensors()}
      collisionDetection={closestCenter}
      onDragStart={(event) => setActive(String(event.active.id))}
      onDragCancel={() => setActive(null)}
      onDragEnd={({ active, over }) => {
        setActive(null);
        if (over) setItems((old) => arrayMove(old, old.indexOf(String(active.id)), old.indexOf(String(over.id))));
      }}
    >
      <SortableContext items={items} strategy={verticalListSortingStrategy}>
        <div className="list" data-testid="list">
          {items.map((id) => <Item key={id} id={id} className="task" />)}
        </div>
      </SortableContext>
      <DragOverlay>{active && <div className="task overlay">{active}</div>}</DragOverlay>
    </DndContext>
  );
}

function Grid() {
  const [items, setItems] = useState([..."ABCDEFGHI"]);
  const [active, setActive] = useState<string | null>(null);
  return (
    <DndContext
      sensors={useDragSensors()}
      collisionDetection={closestCorners}
      onDragStart={(event) => setActive(String(event.active.id))}
      onDragCancel={() => setActive(null)}
      onDragEnd={(event) => {
        setActive(null);
        const over = event.over;
        if (over) setItems((old) => arrayMove(old, old.indexOf(String(event.active.id)), old.indexOf(String(over.id))));
      }}
    >
      <SortableContext items={items} strategy={rectSortingStrategy}>
        <div className="grid">
          {items.map((id) => <Item key={id} id={id} className="tile" />)}
        </div>
      </SortableContext>
      <DragOverlay>{active && <div className="tile overlay" data-testid="overlay">{active}</div>}</DragOverlay>
    </DndContext>
  );
}

function Card({ at }: { at: string }) {
  const { attributes, listeners, setNodeRef, transform } = useDraggable({ id: "card", data: { at } });
  return (
    <div ref={setNodeRef} className="card" data-testid="card" style={{ transform: CSS.Translate.toString(transform) }} {...attributes}>
      <button {...listeners} data-testid="handle">::</button> Card
    </div>
  );
}

function Zone({ id, children }: { id: string; children: React.ReactNode }) {
  const { setNodeRef, isOver } = useDroppable({ id });
  return <div ref={setNodeRef} className="zone" data-testid={id} data-over={isOver}>{children}</div>;
}

function Zones() {
  const [at, setAt] = useState("todo");
  return (
    <DndContext onDragEnd={({ over }) => over && setAt(String(over.id))}>
      <div className="zones">
        {["todo", "doing", "done"].map((id) => <Zone key={id} id={id}>{id}{at === id && <Card at={id} />}</Zone>)}
      </div>
    </DndContext>
  );
}

export function App() {
  return (
    <main>
      <List />
      <Grid />
      <Zones />
    </main>
  );
}
