# Working on Vellium

These rules apply to everyone who changes this repository, people and agents
alike.

## What the project is

Vellium runs unmodified React apps, react-dom included, as native desktop
apps with no WebView: V8, a JavaScript DOM (`packages/@vellium/dom`), Stylo,
Taffy, Parley and wgpu with Vello. It is a fork of Oxreact 0.6.1 (MIT). The
fork keeps the engine. Its own users are .NET apps with a React frontend.

[docs/architecture.md](docs/architecture.md) is the design. Where it is wrong
or silent, open an issue that describes the problem and the options.

The supported scope is the desktop: Linux (Wayland and X11, Vulkan), macOS 12+
(Metal) and Windows 10+ (Direct3D 12), in Compat mode (react-dom on vellium-dom)
on V8, with accessibility through AccessKit. Direct mode, QuickJS-ng, mobile,
embedded and the web target are out of scope; open an issue before working on
any of them.

Nothing is published to npm or crates.io. Vellium is built from this
repository.

## Areas

A commit's scope names the area it changes. Keep a change within one area where
you can. A new top-level area adds its row here in the commit that creates it.

| Area | Paths |
| --- | --- |
| dom | `packages/@vellium/dom` (the JavaScript DOM, events, CSSOM, observers, timers, History and every Web API facade, including Canvas 2D's recorder, FontFace, storage, crypto, clipboard and files, and the journal encoder); `crates/vellium-js` (the V8 embedding, module loader, event loop, `__vellium` bindings, structuredClone); `crates/vellium-journal`; `crates/vellium-net`; `crates/vellium-native` and `crates/vellium-native-macros` (native modules for apps) |
| engine | `crates/vellium-mirror`, `crates/vellium-style`, `crates/vellium-layout`, `crates/vellium-text`, `crates/vellium-assets`, `crates/vellium-a11y`, and code forked from Blitz |
| gpu | `crates/vellium-paint`, `crates/vellium-compositor`, `crates/vellium-gpu` (with `shaders/*.wgsl`), `crates/vellium-canvas` |
| host | `crates/vellium-host` (with the `vellium-runtime` binary that wires the areas together), `crates/vellium-updater` |
| dotnet | `crates/vellium-ffi` (the C ABI), `dotnet/` (the .NET library, its test host and tests), `samples/` |
| tools | `crates/vellium-cli`, `crates/vellium-packer`, `packages/vellium`, `packages/@vellium/vite-plugin`, `tests/`, `apps/`, `scripts/`, `.github/` |
| repo | `docs/`, `vendor/`, `deny.toml`, the root `Cargo.toml`, `package.json` and `rust-toolchain.toml`, `README.md`, `CONTRIBUTING.md`, `SECURITY.md`, `LICENSE`, `NOTICE`, `AGENTS.md` |

**Shared types.** `crates/vellium-types` holds one module per seam between
areas. A change to a module affects both sides of its seam: the commit body says
how it affects the other area, and review covers both.

| Module | Area | Other side |
| --- | --- | --- |
| `journal` | dom | engine |
| `a11y` | engine | gpu |
| `fragment` | engine | gpu |
| `engine` | engine | dom |
| `render` | gpu | engine, dom |
| `host` | host | dom |
| `file` | host | dom |
| `native` | dom | host |
| `pack` | tools | engine |
| `id`, `geometry`, `scroll`, and the rest of the crate | shared | all |

**Wiring.** When a change needs a small edit in another area to connect it (a
crate in `[workspace.dependencies]`, one call site, one line in a list), put that
edit in its own small commit. A larger change to another area is its own pull
request.

**Blockers.** When another area's code blocks a change, don't work around it
inside that area. Build against a stub in your own area, and open an issue that
says exactly what you need.

## Languages and code

- **Rust** for crates: edition 2024, the toolchain pinned in
  `rust-toolchain.toml`, and `[lints] workspace = true` in every crate.
- **`unsafe`** is denied across the workspace. Only `vellium-js` (V8) opts in at
  the crate root. `vellium-mirror` opts in only in the module that implements
  Stylo's DOM traits. In `vellium-host`, narrow `unsafe` opt-ins are limited to:
  the Windows named-pipe transport (`control/pipe.rs`) for Win32 calls std does
  not wrap; the macOS Launch Services receiver (`window/apple_events.rs`) to
  initialize its Objective-C subclass and register its URL and document
  selectors with `NSAppleEventManager`; Windows `window/win32_menu.rs` to attach
  and detach a muda menu on the live winit HWND on its owning thread; Linux
  `drop_wayland.rs` to attach a private `wl_data_device` queue to winit's
  `wl_display` and read `wl_surface` object IDs; Windows/macOS `drop_cursor.rs`
  to query the live cursor position on an OS file drop (X11 uses safe `x11rb`);
  Linux glibc `memory.rs` to call `mallopt` and `malloc_trim`, which std does not
  wrap; and `crash_signal.rs`, whose one `unsafe impl crash_handler::CrashEvent`
  hands the crashing thread's context to the already connected crash monitor
  without allocating or taking locks. `vellium-ffi` opts in only in `src/abi.rs`, which exports the C ABI and reads its callers' pointers. In `vellium-assets`, the only opt-in is the
  `ffi` module in `src/avif.rs`, which calls rav1d's C ABI (`dav1d_*`); the crate
  root stays denied. Every `unsafe` block or `unsafe fn` impl carries a
  `// SAFETY:` comment. Prefer a maintained safe crate, `bytemuck` and safe wgpu
  APIs. A new opt-in stays in one narrow module and needs agreement in an issue
  first.
- **TypeScript** (strict) for packages, shipped as ESM. vellium-dom must run
  unbundled both in Node, for its own tests, and in vellium-js.
- **No new C or C++** beyond what a crate's build already pulls in, such as V8's
  prebuilt library.
- **Reuse before writing.** Search for an existing function first. No duplicate
  helpers, no dead code, no speculative options.

## Licences

The project is MIT. Every new source file starts with
`SPDX-License-Identifier: MIT`.

Dependencies may come in only under MIT, Apache-2.0, BSD-2/3-Clause, ISC, Zlib,
Unicode-3.0, CC0, 0BSD or BSL-1.0, CC-BY-4.0 for data (such as caniuse-lite), or
MPL-2.0 as a dependency (Stylo and its crates). A patched MPL-2.0 file stays
under MPL-2.0 and in its original place, and the patch is recorded, as
`vendor/stylo/PATCHES.md` and `NOTICE` do for Stylo. Nothing under the GPL, LGPL
or AGPL goes into a crate, a package or a build output; a GPL tool that is only
run is fine.

Test apps under `apps/` and test fixtures may also use fonts under the SIL
OFL-1.1, such as KaTeX's, never in a crate or a build output. A package that
only test apps install and that no build output contains may come in under
another permissive licence when `scripts/check-licenses.mjs` names it, with the
licence and the reason, in `APP_ONLY_EXCEPTIONS`; the check fails if a workspace
outside `apps/` comes to depend on it.

The English and Norwegian hyphenation patterns of hyph-utf8 in
`crates/vellium-text/hyphens`, and only these files, may also be under its
all-permissive licence ("Copying and distribution of this file, with or without
modification, are permitted in any medium without royalty provided the copyright
notice and this notice are preserved").

Code copied or forked into the repository keeps its original copyright header
and is recorded in `NOTICE` with its licence and exact commit. `deny.toml`
(cargo-deny) and the npm licence check in `scripts/` enforce these rules.

## Compatibility

- **Apps stay unmodified.** Do not fork, patch or alias React, react-dom or any
  app's source, including `vendor/excalidraw`. Making them work is the DOM's job.
- **Feature detection tells the truth.** Do not define an API Vellium does not
  implement. Where a stub is unavoidable, it must behave like a browser that
  lacks the feature, so the app's fallback path runs.
- **Chromium is the reference.** Behaviour and pixels are compared against the
  pinned Chromium (`scripts/chromium-path.mjs`). A deliberate difference needs
  agreement in an issue first.

## Building and testing

- `npm install`, then `npm run build --workspaces --if-present`. The host and
  `vellium-js` embed the built `@vellium/dom`, so build the JavaScript first.
- `cargo build --release -p vellium-host --bin vellium-runtime` and
  `cargo build --release -p vellium-cli` build the runtime and the `vellium` CLI.
  Build with `-p`, not `--workspace`, when you only need one crate.
- `cargo test -p <crate>` tests one crate. Tests must pass with no window system.
  Tests that need a GPU or a window are `#[ignore]`d or gated on
  `VELLIUM_GPU_TESTS=1` or `VELLIUM_WINDOW_TESTS=1`.
- `npm test --workspace @vellium/dom` runs the DOM tests. `npm test` at the root
  runs every package's tests.
- `cargo run -p vellium-cli -- <command>` runs the `vellium` CLI: `dev`, `build`,
  `pack`, `screenshot`, `inspect` and `replay`. For a headless render,
  `vellium screenshot <dir|html|pack> --out shot.png --gpu-adapter software`.
- `scripts/check.sh` runs the full local check (`node scripts/check.mjs` on
  Windows). `scripts/check-lavapipe.sh` runs the GPU tests on Mesa's software
  adapter. CI (`.github/workflows/ci.yml`) runs a smaller set on GitHub-hosted
  runners.
- On macOS, `vellium build` writes an app bundle, `dist/<name>.app`: the runtime
  in `Contents/MacOS`, the pack in `Contents/Resources/app.velpak`, and an ad-hoc
  signature over the whole bundle. Linux and Windows get one binary with the pack
  appended.
- Build output goes under `target/`, `build/` or `dist/`, never into git.

## Working rules

- **Tests with every change.** Each change comes with the test that shows it
  works: a unit or property test, a WPT case, a reftest against Chromium, a
  react-dom suite case or an app interaction script. Never weaken a test to make
  it pass.
- **Timeouts.** Wrap anything that may not end in a timeout (`timeout`, or
  `node scripts/with-timeout.mjs <seconds> <command>` where there is no
  `timeout`, as on macOS and Windows): windows, Chromium, dev servers, GPU tests
  and watchers. Prefer headless runs, keep windows short-lived, and leave no
  process running when you stop.
- **Commits.** The subject is `type(scope): subject`, lowercase imperative, no
  full stop. Types: `feat`, `fix`, `perf`, `refactor`, `test`, `docs`, `build`,
  `ci`, `chore`. Scope is an area from the table above. The body is optional, a
  few `- ` bullets of non-obvious reasons. One topic per commit, and each commit
  builds and passes its tests. **No `Co-Authored-By`, `Generated-with`,
  `Assisted-by` or similar trailers.**
- **Pull requests.** Rebase on `main` and run the checks your change touches
  before you open or update one. Never force-push `main`, rewrite its history, or
  delete shared branches or tags. The description says what changed and why,
  gives the evidence (test output or screenshot paths), and lists anything left
  open.
