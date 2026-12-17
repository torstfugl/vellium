# Vellium

Vellium opens a React app in a native desktop window without a WebView or a bundled browser. The app's backend is a .NET process, and the window runs inside that process.

The page is an ordinary React build. `react-dom` runs unmodified in V8 against a DOM written in TypeScript. [Stylo](https://github.com/servo/stylo) resolves the CSS, [Taffy](https://github.com/DioxusLabs/taffy) and [Parley](https://github.com/linebender/parley) lay it out, and [wgpu](https://wgpu.rs) draws it with Direct3D 12, Metal or Vulkan.

Vellium is a fork of [Oxreact](https://github.com/project-oxreact/oxreact) 0.6.1 by Ofek Bickel. Oxreact is the engine this project is built on. Vellium adds the .NET host, rich text editing and the work needed for large documents.

## Status

Early. The API changes without notice and there are no packages yet. Windows is the platform we test on real hardware. Linux and macOS are built and tested in CI.

Vellium supports the web APIs that its apps use. It is not a browser and can't open arbitrary websites. [docs/support.md](docs/support.md) lists the supported CSS and web APIs.

## Build

You need the Rust toolchain in `rust-toolchain.toml` (rustup installs it), Node.js and the .NET 10 SDK. Windows also needs the Visual Studio C++ build tools. Linux needs `pkg-config` and the fontconfig headers.

```sh
npm install
npm run build --workspaces --if-present
cargo build --release -p vellium-host --bin vellium-runtime -p vellium-cli --bin vellium
```

Run a built web app in a window:

```sh
target/release/vellium pack path/to/dist --out app.velpak
target/release/vellium-runtime app.velpak
```

[AGENTS.md](AGENTS.md) has the repository layout, the test commands and the code rules. [docs/architecture.md](docs/architecture.md) describes the engine.

## Security

The JavaScript in an app is trusted code. Vellium is not a sandbox, so don't load remote scripts into an app. [SECURITY.md](SECURITY.md) explains how to report a vulnerability.

## Licence

MIT. See [LICENSE](LICENSE). [NOTICE](NOTICE) lists the third-party code in this repository.
