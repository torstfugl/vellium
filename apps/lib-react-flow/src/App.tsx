// SPDX-License-Identifier: MIT
import { useCallback } from "react";
import {
  Background,
  type Connection,
  Controls,
  type Edge,
  Handle,
  MarkerType,
  MiniMap,
  type Node,
  type NodeProps,
  Panel,
  Position,
  ReactFlow,
  addEdge,
  useEdgesState,
  useNodesState,
} from "@xyflow/react";
import "@xyflow/react/dist/style.css";

function Card({ data }: NodeProps<Node<{ name: string }>>) {
  return (
    <div className="card">
      <Handle type="target" position={Position.Top} />
      <label>{data.name}<input className="nodrag" defaultValue={data.name} data-testid={`input-${data.name}`} /></label>
      <Handle type="source" position={Position.Bottom} id="a" />
      <Handle type="source" position={Position.Right} id="b" />
    </div>
  );
}

const nodeTypes = { card: Card };
const firstNodes: Node[] = [
  { id: "1", type: "input", data: { label: "Start" }, position: { x: 250, y: 20 } },
  { id: "2", type: "card", data: { name: "Fetch" }, position: { x: 80, y: 130 } },
  { id: "3", type: "card", data: { name: "Parse" }, position: { x: 380, y: 160 } },
  { id: "4", type: "output", data: { label: "End" }, position: { x: 250, y: 330 } },
  { id: "5", data: { label: "Alone" }, position: { x: 520, y: 330 } },
];
const firstEdges: Edge[] = [
  { id: "1-2", source: "1", target: "2", label: "a long label" },
  { id: "1-3", source: "1", target: "3", type: "smoothstep", markerEnd: { type: MarkerType.ArrowClosed } },
  { id: "2-4", source: "2", target: "4", sourceHandle: "a", type: "step", label: "a longer label" },
  { id: "3-4", source: "3", target: "4", sourceHandle: "b", type: "straight" },
];

export function App() {
  const [nodes, , onNodesChange] = useNodesState(firstNodes);
  const [edges, setEdges, onEdgesChange] = useEdgesState(firstEdges);
  const onConnect = useCallback((connection: Connection) => setEdges((old) => addEdge(connection, old)), [setEdges]);
  return (
    <main>
      <ReactFlow
        nodes={nodes}
        edges={edges}
        nodeTypes={nodeTypes}
        onNodesChange={onNodesChange}
        onEdgesChange={onEdgesChange}
        onConnect={onConnect}
        proOptions={{ hideAttribution: true }}
        zoomOnDoubleClick={false}
      >
        <Background />
        <Controls />
        <MiniMap pannable zoomable />
        <Panel position="top-left"><output>{nodes.length} nodes, {edges.length} edges, {nodes.filter((node) => node.selected).length} picked</output></Panel>
      </ReactFlow>
    </main>
  );
}
