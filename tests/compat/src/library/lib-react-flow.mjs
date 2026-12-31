// SPDX-License-Identifier: MIT
// apps/lib-react-flow: React Flow. Nodes with handles that move and connect,
// edges with labels, panning, zooming, a selection box, controls and a map.

import { pageSteps } from "../scripts/page-state.mjs";

const node = (id) => `.react-flow__node[data-id="${id}"]`;

const steps = pageSteps([
  ["pick a node", (act) => act.click(node(5)), { shot: true }],
  ["drag a node", (act) => act.drag(node(5), -60, 40)],
  ["node by keys", (act) => act.keys("ArrowRight", "shift+ArrowDown")],
  ["drag a card", (act) => act.drag({ x: 100, y: 142 }, 40, 30), { shot: true }],
  ["type in a card", async (act) => {
    await act.click('[data-testid="input-Parse"]');
    await act.type("r!");
  }],
  ["connect", async (act) => {
    const from = await act.at(`${node(5)} .react-flow__handle.source`);
    const to = await act.at(`${node(3)} .react-flow__handle.target`);
    await act.grab(from, to.x - from.x, to.y - from.y, 8);
  }, { shot: true }],
  ["connected", (act) => act.drop()],
  ["connect to nothing", (act) => act.drag(`${node(1)} .react-flow__handle.source`, 150, 60)],
  ["pick an edge", (act) => act.click('.react-flow__edge[data-id="1-2"] .react-flow__edge-textwrapper')],
  ["remove it", (act) => act.keys("Backspace")],
  ["pan", (act) => act.drag({ x: 700, y: 100 }, -80, 50), { shot: true }],
  ["zoom by wheel", (act) => act.wheel({ x: 400, y: 300 }, 0, -200), { shot: true }],
  ["zoom out by wheel", (act) => act.wheel({ x: 200, y: 200 }, 0, 300)],
  ["zoom in", (act) => act.click(".react-flow__controls-zoomin")],
  ["fit", (act) => act.click(".react-flow__controls-fitview"), { shot: true }],
  ["lock", (act) => act.click(".react-flow__controls-interactive")],
  ["locked", (act) => act.drag(node(1), 50, 50)],
  ["unlock", (act) => act.click(".react-flow__controls-interactive")],
  ["the map moves the view", (act) => act.drag(".react-flow__minimap", 30, 20)],
  ["zoom on the map", (act) => act.wheel(".react-flow__minimap", 0, 120), { shot: true }],
  ["leave", (act) => act.click({ x: 780, y: 20 })],
  ["tab to the nodes", (act) => act.keys("Tab", "Tab", "Enter")],
], {
  // React Flow asks for sharp edges there only where it finds window.chrome.
  skip: ".react-flow__minimap-node",
});

export default {
  name: "lib-react-flow",
  dir: "apps/lib-react-flow",
  libraries: ["@xyflow/react"],
  screenshotsReportOnly: "SVG patterns are not drawn, so the background has no dots",
  ...steps,
};
