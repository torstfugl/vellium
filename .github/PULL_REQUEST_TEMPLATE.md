## Summary

- What changed and why?
- Link any related issues (e.g. `Closes #123`).

## Area

Check the primary area(s) touched (see `CONTRIBUTING.md` / `AGENTS.md`):

- [ ] `dom` (`packages/@vellium/dom`, `crates/vellium-js`, `vellium-journal`, `vellium-net`, `vellium-native`)
- [ ] `engine` (`crates/vellium-mirror`, `vellium-style`, `vellium-layout`, `vellium-text`, `vellium-assets`, `vellium-a11y`)
- [ ] `gpu` (`crates/vellium-paint`, `vellium-compositor`, `vellium-gpu`, `vellium-canvas`, `vellium-host`)
- [ ] `tools` (`crates/vellium-cli`, `packages/vellium`, `apps/`, `tests/`, `scripts/`, `.github/`)
- [ ] `docs` (`README.md`, `CONTRIBUTING.md`, `docs/`, `site/`, `skills/`)

## Verification

Paste the commands you ran and their results (or screenshot paths for visual changes):

- [ ] Added or updated tests covering the change
- [ ] `scripts/check.sh` (`node scripts/check.mjs` on Windows) passes
- [ ] New source files start with `SPDX-License-Identifier: MIT`
- [ ] If CSS or Web API support changed, regenerated `docs/support.md`
- [ ] If docs changed, `node site/build.mjs` passes with no broken links

## Open questions

List anything left open or needing a reviewer decision (or remove this section).
