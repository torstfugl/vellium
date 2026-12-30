// SPDX-License-Identifier: MIT
import { useRef, useState } from "react";
import {
  type ColumnFiltersState,
  type SortingState,
  createColumnHelper,
  flexRender,
  getCoreRowModel,
  getExpandedRowModel,
  getFilteredRowModel,
  getGroupedRowModel,
  getSortedRowModel,
  useReactTable,
} from "@tanstack/react-table";
import { useVirtualizer } from "@tanstack/react-virtual";

type Person = { id: number; name: string; city: string; age: number; note: string };

const names = ["Ada", "Blaise", "Carl", "Dorothy", "Edsger", "Frances", "Grace", "Haskell"];
const cities = ["Oslo", "Bergen", "Trondheim", "Molde", "Alta"];
const people: Person[] = Array.from({ length: 1000 }, (_, id) => ({
  id,
  name: `${names[(id * 5) % 8]} ${id}`,
  city: cities[(id * 7) % 5]!,
  age: 20 + ((id * 37) % 60),
  note: "note ".repeat((id * 13) % 9).trim(),
}));

const column = createColumnHelper<Person>();
const columns = [
  column.display({
    id: "pick",
    size: 36,
    enableResizing: false,
    header: ({ table }) => (
      <input
        type="checkbox"
        aria-label="All"
        checked={table.getIsAllRowsSelected()}
        ref={(input) => {
          if (input) input.indeterminate = table.getIsSomeRowsSelected();
        }}
        onChange={table.getToggleAllRowsSelectedHandler()}
      />
    ),
    cell: ({ row }) => (
      <input
        type="checkbox"
        aria-label={`Row ${row.id}`}
        checked={row.getIsSelected()}
        onChange={row.getToggleSelectedHandler()}
      />
    ),
  }),
  column.accessor("name", { header: "Name", size: 160 }),
  column.accessor("city", { header: "City", size: 120 }),
  column.accessor("age", { header: "Age", size: 80, aggregationFn: "mean" }),
  column.accessor("note", { header: "Note", size: 240 }),
];

export function App() {
  const [sorting, setSorting] = useState<SortingState>([]);
  const [filters, setFilters] = useState<ColumnFiltersState>([]);
  const [grouping, setGrouping] = useState<string[]>([]);
  const [selected, setSelected] = useState({});
  const table = useReactTable({
    data: people,
    columns,
    state: { sorting, columnFilters: filters, grouping, rowSelection: selected, columnPinning: { left: ["pick", "name"] } },
    onSortingChange: setSorting,
    onColumnFiltersChange: setFilters,
    onGroupingChange: setGrouping,
    onRowSelectionChange: setSelected,
    columnResizeMode: "onChange",
    getCoreRowModel: getCoreRowModel(),
    getSortedRowModel: getSortedRowModel(),
    getFilteredRowModel: getFilteredRowModel(),
    getGroupedRowModel: getGroupedRowModel(),
    getExpandedRowModel: getExpandedRowModel(),
  });
  const { rows } = table.getRowModel();
  const scroller = useRef<HTMLDivElement>(null);
  const virtualizer = useVirtualizer({
    count: rows.length,
    getScrollElement: () => scroller.current,
    estimateSize: () => 29,
    overscan: 4,
  });
  const items = virtualizer.getVirtualItems();
  const before = items[0]?.start ?? 0;
  const after = virtualizer.getTotalSize() - (items.at(-1)?.end ?? 0);
  return (
    <main>
      <div className="tools">
        <input
          type="search"
          data-testid="filter"
          placeholder="Filter by name"
          value={String(table.getColumn("name")!.getFilterValue() ?? "")}
          onChange={(event) => table.getColumn("name")!.setFilterValue(event.target.value)}
        />
        <button data-testid="group" onClick={() => setGrouping((old) => (old.length ? [] : ["city"]))}>Group by city</button>
        <button data-testid="jump" onClick={() => virtualizer.scrollToIndex(500, { align: "center" })}>Row 500</button>
        <output data-testid="count">{rows.length} rows, {Object.keys(selected).length} picked</output>
      </div>
      <div className="scroller" ref={scroller} data-testid="scroller" tabIndex={0}>
        <table style={{ width: table.getTotalSize() }}>
          <thead>
            {table.getHeaderGroups().map((group) => (
              <tr key={group.id}>
                {group.headers.map((header) => (
                  <th
                    key={header.id}
                    data-testid={`head-${header.column.id}`}
                    className={header.column.getIsPinned() ? "pinned" : ""}
                    style={{ width: header.getSize(), left: header.column.getIsPinned() ? header.column.getStart("left") : undefined }}
                    aria-sort={{ asc: "ascending" as const, desc: "descending" as const, none: "none" as const }[header.column.getIsSorted() || "none"]}
                  >
                    <span onClick={header.column.getToggleSortingHandler()}>
                      {flexRender(header.column.columnDef.header, header.getContext())}
                      {{ asc: " ^", desc: " v", none: "" }[header.column.getIsSorted() || "none"]}
                    </span>
                    {header.column.getCanResize() && (
                      <i
                        className="resizer"
                        data-testid={`resize-${header.column.id}`}
                        onMouseDown={header.getResizeHandler()}
                        onDoubleClick={() => header.column.resetSize()}
                      />
                    )}
                  </th>
                ))}
              </tr>
            ))}
          </thead>
          <tbody>
            {before > 0 && <tr><td colSpan={5} style={{ height: before }} /></tr>}
            {items.map(({ index }) => {
              const row = rows[index]!;
              return (
                <tr key={row.id} data-index={index} ref={virtualizer.measureElement} aria-selected={row.getIsSelected()}>
                  {row.getVisibleCells().map((cell) => (
                    <td
                      key={cell.id}
                      className={cell.column.getIsPinned() ? "pinned" : ""}
                      style={{ left: cell.column.getIsPinned() ? cell.column.getStart("left") : undefined }}
                    >
                      {cell.getIsGrouped() ? (
                        <button onClick={row.getToggleExpandedHandler()}>
                          {row.getIsExpanded() ? "-" : "+"} {String(cell.getValue())} ({row.subRows.length})
                        </button>
                      ) : cell.getIsPlaceholder() ? null : (
                        flexRender(cell.column.columnDef.cell, cell.getContext())
                      )}
                    </td>
                  ))}
                </tr>
              );
            })}
            {after > 0 && <tr><td colSpan={5} style={{ height: after }} /></tr>}
          </tbody>
        </table>
      </div>
    </main>
  );
}
