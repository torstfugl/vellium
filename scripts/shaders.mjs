// SPDX-License-Identifier: MIT
// Compiles Vellium's and Vello's shaders for Direct3D 12 into
// crates/vellium-gpu/shaders/dx12.bin, so that no start has to. Needs Windows
// with a hardware adapter.
import { spawnSync } from "node:child_process";

if (process.platform !== "win32") {
  console.error("FXC only runs on Windows");
  process.exit(1);
}
const test = ["test", "-p", "vellium-gpu", "--test", "dx12_bytecode"];
for (const update of ["1", ""]) {
  const { status } = spawnSync("cargo", [...test, ...process.argv.slice(2)], {
    stdio: "inherit",
    env: { ...process.env, VELLIUM_GPU_TESTS: "1", VELLIUM_UPDATE_SHADERS: update },
  });
  if (status !== 0) process.exit(status ?? 1);
}
