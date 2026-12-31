// SPDX-License-Identifier: MIT
// What the runtime did for an action, from the counts it prints with
// VELLIUM_ENGINE_TIMINGS=1. Never its times, which differ between machines.

import { VelliumDriver } from "./vellium-driver.mjs";

/** `name=1 other=2` as an object of numbers. */
function numbers(line) {
  return Object.fromEntries([...line.matchAll(/([a-z_]+)=(\d+)(?= |$)/g)].map(([, name, value]) => [name, Number(value)]));
}

/**
 * What the lines of an action add up to.
 *
 * `frames` drew something. Of what a frame draws, these are the most of any frame, as shares of the window:
 * `drawn` is the area drawn again, `moved` the area that a scroll moved, `filled` the pixels of all quads and
 * effects in it, one on top of the other, and `clipped` those of them that go through a clip.
 *
 * The others are totals: elements `restyled`, boxes `laidOut` anew, boxes `visited` for fragments, paragraphs
 * `shaped`, long lists of blocks built again as a whole (`stacks`), siblings `passed` on the way to a box, `fragments` changed and display `items` built.
 */
export function sumCounts(lines) {
  const work = {
    frames: 0, drawn: 0, moved: 0, filled: 0, clipped: 0, quads: 0, tilesDrawn: 0, tilesMoved: 0,
    restyled: 0, laidOut: 0, visited: 0, shaped: 0, stacks: 0, passed: 0, fragments: 0, items: 0,
  };
  const most = (name, value) => { work[name] = Math.max(work[name], value); };
  for (const line of lines) {
    const counts = numbers(line);
    if (line.startsWith("vellium-gpu counts")) {
      if (counts.drawn + counts.moved > 0) work.frames++;
      for (const name of ["drawn", "moved", "filled", "clipped"]) most(name, counts[name] / counts.window);
      most("quads", counts.quads);
      most("tilesDrawn", counts.tiles_drawn);
      most("tilesMoved", counts.tiles_moved);
    } else if (line.startsWith("vellium-style ")) {
      work.restyled += counts.elements;
    } else if (line.startsWith("vellium-layout counts")) {
      work.laidOut += counts.layouts_recomputed + counts.segments_recomputed;
      work.visited += counts.boxes_visited;
      work.shaped += counts.paragraphs_shaped;
      work.fragments += counts.fragments_changed;
    } else if (line.startsWith("vellium-layout stacks")) {
      work.stacks += counts.segmented;
    } else if (line.startsWith("vellium-layout splices")) {
      // These only took or lost some children.
      work.stacks -= counts.done;
      work.passed += counts.passed;
    } else if (line.startsWith("vellium-paint counts")) {
      work.items += counts.display_items_rebuilt;
    }
  }
  return work;
}

export class CountingDriver {
  static async launch(options) {
    const driver = await VelliumDriver.launch({
      ...options,
      env: { ...options.env, VELLIUM_ENGINE_TIMINGS: "1" },
    });
    return new CountingDriver(driver);
  }

  constructor(driver) {
    this.driver = driver;
    this._lines = [];
    this._marks = 0;
    this._rest = "";
    this._heard = () => {};
    driver._child.stderr.on("data", (chunk) => {
      const lines = (this._rest + String(chunk)).split("\n");
      this._rest = lines.pop();
      this._lines.push(...lines);
      this._heard();
    });
  }

  /** The lines printed since the last call, once everything before it is done. */
  async lines() {
    const mark = `console.info: counted ${++this._marks}`;
    await this.driver.eval(`console.info("counted ${this._marks}")`);
    const timeout = AbortSignal.timeout(10_000);
    while (!this._lines.includes(mark)) {
      timeout.throwIfAborted();
      await new Promise((resolve) => {
        this._heard = resolve;
        setTimeout(resolve, 1000);
      });
    }
    return this._lines.splice(0, this._lines.indexOf(mark) + 1);
  }

  /** Waits for what a page still does on its own after a change, such as fragments out of view or a scrollbar that fades. */
  async settle() {
    // Without a window the clock of the page stands still between frames, and with it the pause after a key that
    // this work waits for. So each turn has a frame. The pause can start with the second one, and then the first
    // two are quiet before that work starts.
    let quiet = 0;
    for (let turn = 0; turn < 40; turn++) {
      await this.driver.eval("requestAnimationFrame(() => {}); undefined");
      await this.driver.waitForIdle(3);
      await this.lines();
      // Work out of view waits this long for another key.
      await new Promise((resolve) => setTimeout(resolve, 1600));
      const { frames, visited } = sumCounts(await this.lines());
      quiet = frames === 0 && visited === 0 ? quiet + 1 : 0;
      if (quiet === 3) return;
    }
    throw new Error("the page never stops working");
  }

  /** What an action and the frames after it do. */
  async count(action) {
    await this.driver.waitForIdle(3);
    await this.lines();
    await action(this.driver);
    await this.driver.waitForIdle(3);
    return sumCounts(await this.lines());
  }
}
