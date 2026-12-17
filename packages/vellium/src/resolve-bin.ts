// SPDX-License-Identifier: MIT
// Resolves the native Rust `vellium` executable.
// Precedence:
//   1. $VELLIUM_BIN environment variable
//   2. `vellium` (or `vellium.exe` on Windows) on PATH, excluding this JS shim itself.

import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

export interface ResolveVelliumBinaryResult {
  binaryPath: string;
  source: "env" | "path";
}

export interface ResolveVelliumBinaryOptions {
  platform?: string;
  arch?: string;
  env?: NodeJS.ProcessEnv;
  currentScriptPath?: string;
  existsSync?: (filePath: string) => boolean;
  isExecutableFile?: (filePath: string) => boolean;
  realpathSync?: (filePath: string) => string;
}

export class VelliumBinaryNotFoundError extends Error {
  readonly platform: string;
  readonly arch: string;

  constructor(message: string, details: { platform: string; arch: string }) {
    super(message);
    this.name = "VelliumBinaryNotFoundError";
    this.platform = details.platform;
    this.arch = details.arch;
  }
}

function defaultIsExecutableFile(filePath: string): boolean {
  try {
    const stat = fs.statSync(filePath);
    if (!stat.isFile()) return false;
    if (process.platform !== "win32") {
      fs.accessSync(filePath, fs.constants.X_OK);
    }
    return true;
  } catch {
    return false;
  }
}

function safeRealpath(
  filePath: string | undefined,
  realpathSync: (p: string) => string,
): string | null {
  if (!filePath) return null;
  try {
    return realpathSync(filePath);
  } catch {
    return null;
  }
}

function findOnPath(
  binaryName: string,
  platform: string,
  env: NodeJS.ProcessEnv,
  selfRealpath: string | null,
  isExecutableFile: (p: string) => boolean,
  realpathSync: (p: string) => string,
): string | null {
  const pathValue = platform === "win32" ? (env.PATH ?? env.Path ?? "") : (env.PATH ?? "");
  if (!pathValue) return null;
  const sep = platform === "win32" ? ";" : ":";
  const pathImpl = platform === "win32" ? path.win32 : path.posix;

  for (const rawDir of pathValue.split(sep)) {
    const dir = rawDir.trim().replace(/^"(.*)"$/, "$1");
    if (!dir) continue;
    const candidate = pathImpl.join(dir, binaryName);
    if (!isExecutableFile(candidate)) continue;
    const candidateReal = safeRealpath(candidate, realpathSync);
    if (selfRealpath && candidateReal === selfRealpath) {
      continue;
    }
    return candidate;
  }
  return null;
}

export function resolveVelliumBinary(options: ResolveVelliumBinaryOptions = {}): ResolveVelliumBinaryResult {
  const platform = options.platform ?? process.platform;
  const arch = options.arch ?? process.arch;
  const env = options.env ?? process.env;
  const existsSync = options.existsSync ?? fs.existsSync;
  const isExecutableFile = options.isExecutableFile ?? defaultIsExecutableFile;
  const realpathSync = options.realpathSync ?? fs.realpathSync;
  const currentScriptPath =
    options.currentScriptPath ??
    (process.argv[1] ? path.resolve(process.argv[1]) : fileURLToPath(import.meta.url));
  const selfRealpath = safeRealpath(currentScriptPath, realpathSync);

  // 1. Explicit $VELLIUM_BIN override.
  const envBin = env.VELLIUM_BIN?.trim();
  if (envBin) {
    const hasPathSep = envBin.includes("/") || envBin.includes("\\");
    if (existsSync(envBin)) {
      return { binaryPath: envBin, source: "env" };
    }
    if (hasPathSep) {
      throw new VelliumBinaryNotFoundError(
        `vellium: VELLIUM_BIN is set to "${envBin}", but that file does not exist.`,
        { platform, arch },
      );
    }
    const foundEnv = findOnPath(envBin, platform, env, selfRealpath, isExecutableFile, realpathSync);
    if (foundEnv) {
      return { binaryPath: foundEnv, source: "env" };
    }
    throw new VelliumBinaryNotFoundError(
      `vellium: VELLIUM_BIN is set to "${envBin}", which was not found on PATH.`,
      { platform, arch },
    );
  }

  // 2. `vellium` (or `vellium.exe` on Windows) on PATH, skipping this shim to prevent recursion.
  const pathBinaryName = platform === "win32" ? "vellium.exe" : "vellium";
  const foundOnPath = findOnPath(
    pathBinaryName,
    platform,
    env,
    selfRealpath,
    isExecutableFile,
    realpathSync,
  );
  if (foundOnPath) {
    return { binaryPath: foundOnPath, source: "path" };
  }

  throw new VelliumBinaryNotFoundError(
    [
      `vellium: could not find the native "vellium" binary for ${platform}-${arch}.`,
      `Build it from source (cargo build --release -p vellium-cli -p vellium-host) and`,
      `set VELLIUM_BIN=/path/to/vellium or put vellium on your PATH.`,
    ].join("\n"),
    { platform, arch },
  );
}
