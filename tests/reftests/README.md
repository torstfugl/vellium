<!-- SPDX-License-Identifier: MIT -->
# Reftests

Each case is an HTML page rendered by the pinned Chromium
(`scripts/chromium-path.mjs`) and by Vellium, and the two images are
compared. Chromium's renders are committed under `tests/results/<suite>/expected/`.
The suites, named by their directories under `cases/`:

| Suite | Cases | What it covers |
| --- | --- | --- |
| `smoke` | 1 | Proves the harness: one page rendered by Chromium and compared with its committed baseline. |
| `r1` | 186 | **R1**: static HTML and CSS, no JavaScript, with bundled fonts. See [cases/r1/README.md](cases/r1/README.md). |
| `r2-forms` | 8 | **R2**: form controls, text fields, buttons, selects, dates, colors and files, focus and resize grips. |
| `r3-canvas` | 16 | **R3**: Canvas 2D as Excalidraw uses it: rough.js shapes, freehand strokes, text, dashes, transforms, clips, `drawImage` and the dark-mode filter. |
| `shadow-dom` | 4 | Shadow trees built by script: named and default slots with fallback, scoped and adopted styles, `:host` and `::slotted()`, and a context menu built like Monaco's context view. |
| `iframes` | 4 | Default and CSS sizing, inline baseline, transparency, resize, rounded clips, stacking, and nested scrolling with viewport-fixed content. |
| `layout` | 20 | Layout regression cases: a figure grid, boxes that only clip, transforms that make boxes scroll, table rows that move, boxes that hide their backface, double borders of every width, backgrounds of table columns, the edges of inline boxes in text of both directions, container queries, floats and their shapes, the gradients, text and clips of inline SVG, what SVGs and boxes draw with elements elsewhere on the page, subgrids, boxes beside their anchors, the legends of fieldsets with focus rings, sizes by content, container and ratio, the markers of lists, the posters of videos, and hyphens. |
| `motion` | 1 | A CSS animation case. |
| `stacks` | 4 | Long stacks of blocks: margins that collapse through empty blocks, the end padding of scrollers, aligned children and the first and last margins. |

`node tests/reftests/src/cli.mjs --suite <suite> --mode compare` renders a
suite with Vellium and compares it with the baselines; `--filter`,
`--vellium-bin`, `--runtime` and `--gpu-adapter` narrow or point the run. The
default mode, `--mode chromium`, re-renders the baselines into
`tests/results/` instead, so run it only to update them, on Linux.

## New pages

`src/new-pages.mjs` lays random pages out in Chromium and in vellium-layout and
compares the rect, client size and scroll size of each element. Its first lines
say how to run it. `--reduce` makes the pages that differ small.
