// SPDX-License-Identifier: MIT
import { useEffect, useRef, useState } from "react";
import L from "leaflet";
import "leaflet/dist/leaflet.css";

/** Draws each tile itself, so the map needs no network. */
const Tiles = L.GridLayer.extend({
  createTile(at: L.Coords) {
    const tile = document.createElement("canvas");
    tile.width = 256;
    tile.height = 256;
    const pen = tile.getContext("2d")!;
    pen.fillStyle = (at.x + at.y) % 2 ? "#e0f2fe" : "#dcfce7";
    pen.fillRect(0, 0, 256, 256);
    pen.strokeStyle = "#94a3b8";
    pen.strokeRect(0.5, 0.5, 255, 255);
    pen.fillStyle = "#475569";
    pen.font = "16px Sans";
    pen.fillText(`${at.z}/${at.x}/${at.y}`, 10, 24);
    return tile;
  },
}) as unknown as new () => L.GridLayer;

export function App() {
  const place = useRef<HTMLDivElement>(null);
  const [state, setState] = useState("");
  useEffect(() => {
    const map = L.map(place.current!, { center: [59.91, 10.75], zoom: 5, zoomAnimation: false, fadeAnimation: false, inertia: false, wheelPxPerZoomLevel: 10 });
    map.attributionControl.setPrefix(false);
    const base = new Tiles().addTo(map);
    const shapes = L.layerGroup([
      L.polygon([[62, 6], [63, 12], [59, 14], [58, 8]], { color: "#7c3aed" }).bindTooltip("A polygon"),
      L.circle([57, 5], { radius: 90_000, color: "#f97316" }).bindPopup("A circle"),
      L.polyline([[55, 2], [56, 12], [60, 20]], { color: "#0f766e", dashArray: "6 6" }),
    ]).addTo(map);
    const pin = L.marker([59.91, 10.75], { draggable: true, icon: L.divIcon({ className: "pin", iconSize: [24, 24], html: "1" }) })
      .addTo(map)
      .bindPopup("<b>Oslo</b><br>with a popup");
    L.control.layers({ Base: base }, { Shapes: shapes }).addTo(map);
    L.control.scale().addTo(map);
    const show = () => {
      const { lat, lng } = map.getCenter();
      setState(`${map.getZoom()} at ${lat.toFixed(2)} ${lng.toFixed(2)}, pin ${pin.getLatLng().lat.toFixed(2)} ${pin.getLatLng().lng.toFixed(2)}`);
    };
    map.on("moveend zoomend", show);
    pin.on("dragend", show);
    show();
    return () => { map.remove(); };
  }, []);
  return (
    <main>
      <div className="map" ref={place} data-testid="map" />
      <output data-testid="state">{state}</output>
    </main>
  );
}
