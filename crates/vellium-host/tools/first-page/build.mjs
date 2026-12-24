// SPDX-License-Identifier: MIT
// Builds the page first-page measures: node build.mjs <out directory>
import { copyFile, mkdir, readFile, writeFile } from "node:fs/promises";
import { createRequire } from "node:module";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { optimize } from "@tailwindcss/node";
import { build } from "esbuild";
import { compile } from "tailwindcss";

const here = dirname(fileURLToPath(import.meta.url));
const require = createRequire(import.meta.url);
const out = process.argv[2];
if (!out) throw new Error("usage: node build.mjs <out directory>");
const assets = join(out, "assets");
await mkdir(assets, { recursive: true });

const fonts = join(here, "../../../../tests/reftests/cases/r1/_assets/fonts");
for (const font of ["LiberationSans-Regular", "LiberationSans-Bold", "LiberationMono-Regular"]) {
  await copyFile(join(fonts, `${font}.woff2`), join(assets, `${font}.woff2`));
}
await copyFile(join(here, "index.html"), join(out, "index.html"));

const result = await build({
  entryPoints: [join(here, "main.jsx")],
  outfile: join(assets, "index.js"),
  bundle: true,
  minify: true,
  format: "esm",
  jsx: "automatic",
  define: { "process.env.NODE_ENV": '"production"' },
  platform: "browser",
  external: ["fs", "path", "os", "inspector", "perf_hooks", "source-map-support", "crypto", "buffer", "module"],
  logLevel: "error",
  metafile: true,
});

// The classes the page uses, and those a large app has beside them.
const used = (await readFile(join(here, "main.jsx"), "utf8")).match(/[^\s"'`{}]+/g);
const colors = ["red", "orange", "amber", "green", "teal", "sky", "blue", "violet", "pink", "slate"];
const candidates = new Set(used);
for (const color of colors) {
  for (const shade of [50, 100, 200, 300, 400, 500, 600, 700, 800, 900]) {
    for (const kind of ["bg", "text", "border", "ring", "fill"]) {
      const name = `${kind}-${color}-${shade}`;
      candidates.add(name);
      if (shade % 200 === 0) for (const v of ["hover", "dark"]) candidates.add(`${v}:${name}`);
    }
  }
}
for (const n of [0, 0.5, 1, 1.5, 2, 2.5, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 14, 16, 20, 24, 32, 40, 48, 64]) {
  for (const kind of ["p", "px", "py", "pt", "pb", "pl", "pr", "m", "mx", "my", "mt", "mb", "ml", "mr", "gap", "w", "h", "size", "min-w", "min-h", "max-w", "top", "left", "right", "bottom", "translate-x", "translate-y"]) {
    candidates.add(`${kind}-${n}`);
    if (n % 2 === 0) for (const v of ["sm", "lg", "data-[state=open]"]) candidates.add(`${v}:${kind}-${n}`);
  }
}
const input = await readFile(join(here, "main.css"), "utf8");
const compiler = await compile(input, {
  base: here,
  loadStylesheet: async (id, base) => {
    const path = require.resolve(id === "tailwindcss" ? "tailwindcss/index.css" : id);
    return { path, base, content: await readFile(path, "utf8") };
  },
});
const css = optimize(compiler.build([...candidates]), { minify: true }).code;
await writeFile(join(assets, "index.css"), css);
console.log(
  `css ${css.length}, script ${result.metafile.outputs[Object.keys(result.metafile.outputs)[0]].bytes}`,
);
