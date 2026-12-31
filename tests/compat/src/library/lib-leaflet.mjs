// SPDX-License-Identifier: MIT
// apps/lib-leaflet: Leaflet with tiles that the page draws, so without a
// network. Panning, zooming, a marker that moves, popups, tooltips, shapes and
// the list of layers. Leaflet takes a turn of the wheel for more in Chrome, so
// the map goes as far as it can with each.

import { pageSteps } from "../scripts/page-state.mjs";

const map = '[data-testid="map"]';

const steps = pageSteps([
  ["pan", (act) => act.drag(map, 90, -40), { shot: true }],
  ["pan by keys", (act) => act.keys("ArrowRight", "ArrowDown")],
  ["zoom in", (act) => act.click(".leaflet-control-zoom-in"), { shot: true }],
  ["zoom by wheel", (act) => act.wheel(map, 0, 240)],
  ["zoom by key", (act) => act.type("-=")],
  ["zoom by double click", (act) => act.dblclick({ x: 500, y: 400 })],
  ["zoom back", (act) => act.click(".leaflet-control-zoom-out")],
  ["popup of the pin", (act) => act.click(".pin"), { shot: true }],
  ["popup closes", (act) => act.click(".leaflet-popup-close-button")],
  ["drag the pin", (act) => act.drag(".pin", 60, 50)],
  ["tooltip", (act) => act.hover("path.leaflet-interactive"), { shot: true }],
  ["popup of the circle", (act) => act.click("path.leaflet-interactive:nth-of-type(2)")],
  ["layers", (act) => act.hover(".leaflet-control-layers"), { shot: true }],
  ["shapes off", (act) => act.click(".leaflet-control-layers-overlays input")],
  ["zoom box", async (act, driver) => {
    await act.hover({ x: 300, y: 300 });
    await driver.wheel(300, 300, 0, -240);
  }, { shot: true }],
]);

export default {
  name: "lib-leaflet",
  dir: "apps/lib-leaflet",
  libraries: ["leaflet"],
  screenshotsReportOnly: "antialiased strokes in SVG and text in SVG images differ by up to 1.1%",
  ...steps,
};
