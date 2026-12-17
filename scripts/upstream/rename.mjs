// SPDX-License-Identifier: MIT
// Renames an Oxreact tree to Vellium. Run it on an upstream commit before merging that commit.
import { execFileSync } from "node:child_process";
import { mkdirSync, readFileSync, renameSync, writeFileSync } from "node:fs";
import { dirname } from "node:path";

import { renameFixture } from "./fixtures.mjs";

// Attribution, history and vendored sources keep the upstream name.
const KEEP = [/^LICENSE$/, /^NOTICE$/, /^CHANGELOG\.md$/, /^THIRD_PARTY_NOTICES\.txt$/, /^vendor\//, /^scripts\/upstream\//];
const UPSTREAM_LINK = /project-oxreact(?:\/oxreact|\.github\.io\/oxreact)?/g;
const NAMES = [["oxreact", "vellium"], ["Oxreact", "Vellium"], ["OXREACT", "VELLIUM"], ["oxpak", "velpak"], ["Oxpak", "Velpak"], ["OXPAK", "VELPAK"]];

const rename = (text) => NAMES.reduce((out, [from, to]) => out.replaceAll(from, to), text);

function renameContent(text) {
  const links = [];
  const masked = text.replace(UPSTREAM_LINK, (link) => `\u0000${links.push(link) - 1}\u0000`);
  return rename(masked).replace(/\u0000(\d+)\u0000/g, (_, index) => links[Number(index)]);
}

const files = execFileSync("git", ["ls-files", "-z"], { encoding: "utf8", maxBuffer: 1 << 28 }).split("\0").filter(Boolean);
for (const path of files) {
  if (KEEP.some((rule) => rule.test(path))) continue;
  const target = rename(path);
  if (target !== path) {
    mkdirSync(dirname(target), { recursive: true });
    renameSync(path, target);
  }
  const bytes = readFileSync(target);
  if (bytes.includes(0)) {
    const fixture = renameFixture(target, bytes);
    if (fixture !== null) writeFileSync(target, fixture);
    continue;
  }
  const text = bytes.toString("utf8");
  const next = renameContent(text);
  if (next !== text) writeFileSync(target, next);
}
