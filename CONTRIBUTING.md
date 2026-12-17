# Contributing to Vellium

Open an issue before a large change. [AGENTS.md](AGENTS.md) holds the rules for
areas, `unsafe`, licences, tests and commits, and applies to people and agents
alike.

## Build and test

You need Rust through [rustup](https://rustup.rs) (it picks up the toolchain in
`rust-toolchain.toml`), Node.js 26 and the platform build tools: a C/C++
toolchain, `pkg-config`, `libclang` and fontconfig headers on Linux, the Xcode
command line tools on macOS, or Visual Studio Build Tools with the C++ workload
on Windows. Headless GPU work on Linux uses Mesa lavapipe.

```sh
git clone https://github.com/torstfugl/vellium.git
cd vellium
npm install
npm run build --workspaces --if-present
cargo build --release -p vellium-host --bin vellium-runtime -p vellium-cli
npm test --workspace @vellium/dom
cargo test -p vellium-layout
```

`scripts/check.sh` (`node scripts/check.mjs` on Windows) runs the full local
check.

## Pull requests

- Include a test that shows the change works.
- Start every new source file with `SPDX-License-Identifier: MIT` and keep new
  dependencies within the licences in `deny.toml`.
- Write commits as `type(scope): subject`, for example
  `fix(dom): keep focus after a blur handler removes the node`.
- Regenerate [docs/support.md](docs/support.md) when a change alters supported
  CSS or Web APIs (the commands are at the bottom of that file).
- Report security problems privately, as [SECURITY.md](SECURITY.md) describes.

By contributing you agree to follow the [Code of Conduct](CODE_OF_CONDUCT.md)
and license your work under the MIT licence.
