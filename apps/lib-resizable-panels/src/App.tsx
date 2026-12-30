// SPDX-License-Identifier: MIT
import { useState } from "react";
import { Group, Panel, Separator, usePanelRef } from "react-resizable-panels";

export function App() {
  const side = usePanelRef();
  const [layout, setLayout] = useState("");
  return (
    <main>
      <div className="tools">
        <button data-testid="collapse" onClick={() => (side.current!.isCollapsed() ? side.current!.expand() : side.current!.collapse())}>Side</button>
        <button data-testid="resize" onClick={() => side.current!.resize("40%")}>40%</button>
        <output data-testid="layout">{layout}</output>
      </div>
      <Group
        className="group"
        orientation="horizontal"
        id="outer"
        onLayoutChanged={(next) => setLayout(Object.entries(next).map(([id, size]) => `${id} ${Math.round(size)}`).join(", "))}
      >
        <Panel id="side" panelRef={side} defaultSize="25%" minSize="15%" maxSize="60%" collapsible collapsedSize="5%" className="panel">Side</Panel>
        <Separator id="first" className="separator" data-testid="first" />
        <Panel id="middle" minSize="20%">
          <Group className="group" orientation="vertical" id="inner">
            <Panel id="editor" defaultSize="70%" minSize="50px" className="panel">
              <div className="long">{Array.from({ length: 30 }, (_, index) => <div key={index}>Line {index + 1}</div>)}</div>
            </Panel>
            <Separator id="second" className="separator" data-testid="second" />
            <Panel id="terminal" minSize="20%" className="panel">Terminal</Panel>
          </Group>
        </Panel>
        <Separator id="third" className="separator" data-testid="third" />
        <Panel id="detail" defaultSize="20%" minSize="100px" className="panel">Detail</Panel>
      </Group>
    </main>
  );
}
