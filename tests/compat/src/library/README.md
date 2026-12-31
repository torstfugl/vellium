<!-- SPDX-License-Identifier: MIT -->
# Library app registrations

One module per library compat app. Each module's default export registers the
app with `../library-apps.mjs`:

```js
export default {
  name: "lib-redux",          // the module's file name, without .mjs
  dir: "apps/lib-redux",      // the app, an npm workspace under apps/
  libraries: ["redux", "react-redux"],
  script: runReduxScript,      // runs unchanged on ChromiumDriver and VelliumDriver
};
```

An app whose screenshots cannot meet the app tolerance yet for a known engine
reason adds `screenshotsReportOnly: "<why, naming the issue>"`. Its DOM
checkpoints still have to match Chromium exactly; its screenshots are
compared and reported but do not fail the run. The tolerance itself never
changes per app.

The script returns `{ checkpoints, screenshots }` like the scripts in
`../scripts/`. `compat.test.mjs` runs every registered app in Chromium on
`npm test`, and `compare-apps.mjs --apps library` runs them in both engines
and writes `tests/results/library-apps/`.

Apps of component libraries, whose markup the library makes, describe their
script as a list of steps with `pageSteps` of `../scripts/page-state.mjs`. It
records the whole page after each step: every element with its attributes and
box, the focus, the selection, values and scroll positions. Its `compareState`
lets edges differ by less than a pixel, because fonts and layout units round
apart there. `skip` names what a library makes for some
browsers only, and `ignore` matches what of a line counts what the library made
on the way. The script also returns how long each step took to come to rest, and
`compare-apps.mjs` prints those that take Vellium more than twice as long.
