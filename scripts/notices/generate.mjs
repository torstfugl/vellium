#!/usr/bin/env node
// SPDX-License-Identifier: MIT
// Writes THIRD_PARTY_NOTICES.txt, the licences of the third-party software
// linked into the shipped vellium and vellium-runtime binaries:
//   1. the libraries in V8's prebuilt static library, from
//      scripts/notices/v8/components.json and the licence texts beside it;
//   2. the Rust crates, from cargo-about with scripts/notices/about.toml;
//   3. the hyphenation patterns in crates/vellium-text/hyphens.
// See scripts/notices/README.md.
//
// Usage: node scripts/notices/generate.mjs [--check]
//   --check  exit 1 if THIRD_PARTY_NOTICES.txt is out of date, without writing it.

import { execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";

const here = path.dirname(fileURLToPath(import.meta.url));
const repoRoot = path.resolve(here, "../..");
export const NOTICES_PATH = path.join(repoRoot, "THIRD_PARTY_NOTICES.txt");
// The version whose output is committed; others may order or word it differently.
const CARGO_ABOUT_VERSION = "0.9.3";
const RULE = "=".repeat(80);
const THIN_RULE = "-".repeat(80);

/** The version of `name` that Cargo.lock resolves. */
function lockedVersion(name) {
  const lock = fs.readFileSync(path.join(repoRoot, "Cargo.lock"), "utf8");
  const match = lock.match(new RegExp(`\\[\\[package\\]\\]\\nname = "${name}"\\nversion = "([^"]+)"`));
  if (!match) throw new Error(`Cargo.lock has no package ${name}`);
  return match[1];
}

function v8Section() {
  const manifest = JSON.parse(fs.readFileSync(path.join(here, "v8/components.json"), "utf8"));
  const locked = lockedVersion("v8");
  if (manifest.v8Crate !== locked) {
    throw new Error(
      `scripts/notices/v8 describes the v8 crate ${manifest.v8Crate}, but Cargo.lock has ${locked}. ` +
        "Update the components and licence texts for the new V8 first (scripts/notices/README.md).",
    );
  }
  const entries = manifest.components.map((component) => {
    const texts = component.files.map((file) =>
      fs.readFileSync(path.join(here, "v8", file), "utf8").replace(/\r\n/g, "\n").trimEnd(),
    );
    return [
      RULE,
      `${component.name} ${component.version}`,
      `Licence: ${component.license}`,
      `Source: ${component.source}`,
      THIN_RULE,
      "",
      texts.join(`\n\n${THIN_RULE}\n\n`),
      "",
    ].join("\n");
  });
  return [
    `Part 1: libraries bundled in V8's prebuilt static library (v8 crate ${locked})`,
    "",
    ...entries,
  ].join("\n");
}

// cargo-about groups identical licence texts. Keep a group whenever at least
// one third-party crate uses it, including local patches outside the workspace.
export function renderRustLicenses(licenses, workspaceMembers) {
  const members = new Set(workspaceMembers);
  const groups = [];
  for (const license of licenses) {
    const users = license.used_by.map(entry => entry.crate).filter(crate => !members.has(crate.id));
    if (users.length === 0) continue;
    const names = users.map(crate => `  ${crate.name} ${crate.version}${crate.repository ? ` <${crate.repository}>` : ""}`);
    groups.push([RULE, license.name, "Used by:", ...names, THIN_RULE, "", license.text].join("\n"));
  }
  return groups.join("\n").replace(/\r\n/g, "\n").trim();
}

function rustSection() {
  const version = execFileSync("cargo", ["about", "--version"], { encoding: "utf8" }).trim();
  if (version !== `cargo-about ${CARGO_ABOUT_VERSION}`) {
    throw new Error(
      `found ${version}; install cargo-about ${CARGO_ABOUT_VERSION} with ` +
        `cargo install cargo-about --locked --features cli --version ${CARGO_ABOUT_VERSION}`,
    );
  }
  // cargo-about runs offline, so its output never depends on a network lookup;
  // fetch the locked crates first so a clean checkout has them.
  execFileSync("cargo", ["fetch", "--locked"], { cwd: repoRoot, stdio: ["ignore", "ignore", "inherit"] });
  const metadata = JSON.parse(execFileSync("cargo",
    ["metadata", "--format-version=1", "--no-deps", "--locked", "--offline"],
    { cwd: repoRoot, encoding: "utf8" }));
  // Written to a file because cargo-about refuses a redirected stdout when it
  // finds PowerShell's environment.
  const folder = fs.mkdtempSync(path.join(os.tmpdir(), "vellium-notices-"));
  let report;
  try {
    const output = path.join(folder, "about.json");
    execFileSync(
      "cargo",
      [
        "about",
        "generate",
        "--locked",
        "--offline",
        "--fail",
        "--workspace",
        "-c",
        path.join(here, "about.toml"),
        "--format", "json",
        "--output-file", output,
      ],
      { cwd: repoRoot, stdio: ["ignore", "ignore", "inherit"] },
    );
    report = fs.readFileSync(output, "utf8");
  } finally {
    fs.rmSync(folder, { recursive: true, force: true });
  }
  const text = renderRustLicenses(JSON.parse(report).licenses, metadata.workspace_members);
  return ["Part 2: Rust crates", "", text, ""].join("\n");
}

const PATTERNS = path.join(repoRoot, "crates/vellium-text/hyphens");

/** The title, copyright and licence that a pattern file of hyph-utf8 begins with. */
export function patternNotice(text) {
  const lines = text.replace(/\r\n/g, "\n").split("\n");
  const end = lines.findIndex((line) => /^% =+$/.test(line));
  const head = lines.slice(0, end);
  if (end < 1 || !head.every((line) => line.startsWith("%")) || !head.some((line) => line.startsWith("% licence:"))) {
    throw new Error("a pattern file has no notice at its start");
  }
  return head.map((line) => line.replace(/^% ?/, "").trimEnd()).join("\n");
}

function patternsSection() {
  const entries = fs.readdirSync(PATTERNS).sort().map((file) => {
    const notice = patternNotice(fs.readFileSync(path.join(PATTERNS, file), "utf8"));
    return [RULE, `${file} of hyph-utf8`, "Source: https://www.hyphenation.org/tex", THIN_RULE, "", notice, ""].join("\n");
  });
  return ["Part 3: hyphenation patterns, packed into the binaries", "", ...entries].join("\n");
}

export function renderNotices() {
  return [
    "Third-party software in Vellium",
    "",
    "The vellium CLI, the vellium-runtime binary and every app that `vellium build`",
    "makes from the runtime include the software listed below. Each entry names",
    "the licence it is used under, followed by the licence text. Print this file",
    "from a runtime or a built app with `--third-party-notices`.",
    "",
    "This file is generated by scripts/notices/generate.mjs. Do not edit it.",
    "",
    v8Section(),
    rustSection(),
    patternsSection(),
  ].join("\n");
}

const isMain = process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url);
if (isMain) {
  try {
    const check = process.argv.includes("--check");
    const notices = renderNotices();
    if (check) {
      const current = fs.existsSync(NOTICES_PATH) ? fs.readFileSync(NOTICES_PATH, "utf8") : null;
      if (current !== notices) {
        console.error(
          "THIRD_PARTY_NOTICES.txt is out of date; run node scripts/notices/generate.mjs and commit the result.",
        );
        process.exit(1);
      }
      console.log("THIRD_PARTY_NOTICES.txt is up to date.");
    } else {
      fs.writeFileSync(NOTICES_PATH, notices);
      console.log(`wrote ${path.relative(repoRoot, NOTICES_PATH)} (${notices.length} bytes)`);
    }
  } catch (error) {
    console.error(error instanceof Error ? error.message : String(error));
    process.exit(1);
  }
}
