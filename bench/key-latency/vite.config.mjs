// SPDX-License-Identifier: MIT
import { defineConfig } from "vite";

export default defineConfig({
  base: "./",
  define: { "globalThis.BLOCKS": JSON.stringify(process.env.BLOCKS ?? null) },
  esbuild: { jsx: "automatic" },
  build: { minify: false },
});
