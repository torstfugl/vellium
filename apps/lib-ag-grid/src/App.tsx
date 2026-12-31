// SPDX-License-Identifier: MIT
import { useMemo, useRef, useState } from "react";
import { AllCommunityModule, type ColDef, ModuleRegistry, themeQuartz } from "ag-grid-community";
import { AgGridReact } from "ag-grid-react";

ModuleRegistry.registerModules([AllCommunityModule]);

type Car = { id: number; make: string; model: string; price: number; sold: boolean; date: string };
const makes = ["Toyota", "Ford", "Porsche", "BMW", "Aston"];
const cars: Car[] = Array.from({ length: 1000 }, (_, id) => ({
  id,
  make: makes[(id * 3) % 5]!,
  model: `Model ${(id * 7) % 97}`,
  price: 10_000 + ((id * 7919) % 90_000),
  sold: id % 4 === 0,
  date: `2024-0${1 + (id % 9)}-1${id % 9}`,
}));
const theme = themeQuartz.withParams({ fontFamily: "Sans" });

function Price({ value }: { value: number }) {
  return <b>${value.toLocaleString("en-US")}</b>;
}

export function App() {
  const grid = useRef<AgGridReact<Car>>(null);
  const [search, setSearch] = useState("");
  const [picked, setPicked] = useState(0);
  const columns = useMemo<ColDef<Car>[]>(
    () => [
      { field: "id", width: 90, pinned: "left" },
      { field: "make", filter: true, editable: true },
      { field: "model", editable: true, filter: true },
      { field: "price", cellRenderer: Price, filter: "agNumberColumnFilter" },
      { field: "sold", width: 100, editable: true },
      { field: "date", cellEditor: "agTextCellEditor" },
    ],
    [],
  );
  return (
    <main>
      <div className="tools">
        <input data-testid="search" placeholder="Search" value={search} onChange={(event) => setSearch(event.target.value)} />
        <button data-testid="jump" onClick={() => grid.current!.api.ensureIndexVisible(700, "middle")}>Row 700</button>
        <output>{picked} picked</output>
      </div>
      <div className="grid">
        <AgGridReact<Car>
        ensureDomOrder
          ref={grid}
          theme={theme}
          rowData={cars}
          columnDefs={columns}
          defaultColDef={{ width: 170 }}
          getRowId={({ data }) => String(data.id)}
          rowSelection={{ mode: "multiRow" }}
          quickFilterText={search}
          animateRows={false}
          onSelectionChanged={({ api }) => setPicked(api.getSelectedNodes().length)}
        />
      </div>
    </main>
  );
}
