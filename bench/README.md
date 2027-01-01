# Host benchmark

Runs the same Mnemo build in each host listed in `hosts/` and compares them. Windows only.

```
node bench/run.mjs --profiles <dir> --out <dir> --label "final comparison"
```

- Hosts: every `hosts/*.json` except `*.example.json`. Copy `hosts/vellium.example.json` to `hosts/vellium.json` and fill in `exe` and `windowMatch`. `${DATA_DIR}` in `args` and `env` becomes the fresh profile folder. `MNEMO_DATA_DIR` is always set.
- Runs: `--runs 5` per host, interleaved ABBA then BAAB. A void run is retried up to `--retries`.
- Profile: seeded once through Mnemo's HTTP API with the first host (or `--seed-host`), read back, saved in `<profiles>/seed`, copied for every run.
- Quiet machine: before every window or input step the harness waits for 5 minutes without user input (`--min-idle-minutes`, `--not-before HH:MM`), then aborts the run if input arrives that it did not send itself. `--no-input-guard` turns this off.
- Input only goes to the window of the launched process tree, only while it is foreground. The window is pinned topmost and resized to a 1440x900 client area, and every click uses fixed client coordinates (see `lib/runner.mjs`, `LAYOUT`).
- Memory is read 10 s after a note opens and again `--late-seconds` (default 90) after, with the elapsed time stored, so a host that releases memory when idle shows both points.
- Output: `runs/<host>-<n>/run.json` plus the screenshots, `summary.json`, `summary.md`.

Proof: each run OCRs screenshots (Windows OCR, English) for the expected note titles, block markers and the final sentinel block of the 10000 block note. A run with any failed proof, lost foreground or aborted step is void and excluded.

Limits
- PresentMon needs admin or the Performance Log Users group, so scroll uses a screen capture fallback: distinct frames seen at roughly 4 ms polling, and missed frames counted as refresh intervals with no new image during the scroll.
- Key to pixel uses GDI screen capture, not DXGI duplication. `summary.md` prints the floor measured against a plain window that only flips its colour.
- Private bytes and commit are the same number on Windows for these processes. Both are reported.
- Needs the .NET SDK for the `native/` helper, built on first use into `.build/`.

## Keys in a note editor

`key-latency/` is a page of its own: a ProseMirror editor with React around it,
made the way Tiptap apps are. `key-latency/run.mjs` types in it through the
control interface and prints how long each kind of key takes until its frame is
submitted. It runs headless on any system, and says at its top how to start it.

## Loading a long page

`page-load/run.mjs` times pages of 100, 1,000 and 10,000 paragraphs of text from
their HTML to the frame that shows them, and a new width for the window. It takes
several runtimes, and Chromium to compare with, and has them take turns. It runs
headless on any system, and says at its top what each number is.

## Editing a long note

`editing/` puts an app around the editor page of `key-latency/`: it measures the
blocks, checks the spelling and saves the whole note while someone types. In a
note of 10,000 blocks `editing/run.mjs` times the keys right after opening, and
then one click, key, selection, format, undo, copy and paste at a time. It takes
several runtimes, and Chromium to compare with, and has them take turns. It runs
headless on any system, and says at its top how to start it.

## Changing many rows

`updates/run.mjs` changes a list of 1,000 rows the way an app does when its data
changes: the text in one row or in each, a class on each, sorting, swapping,
removing, appending and replacing. The rows are those of a table, flex boxes or
lines of text. It takes several runtimes, and Chromium to compare with, and has them
take turns. It runs headless on any system, and says at its top what each number is.

## Boxes in each other

`nesting/run.mjs` puts 5 to 400 panels, grids, flex boxes, clips or groups in each
other and times their layout, their first frame and an edit in the innermost one. It
takes several runtimes, and Chromium to compare with, and has them take turns. It runs
headless on any system, and says at its top what each number is.
