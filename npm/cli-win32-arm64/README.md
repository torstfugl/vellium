# @vellium/cli-win32-arm64

Prebuilt native `vellium` CLI and `vellium-runtime` binaries for **Windows arm64**. This platform package is normally installed automatically by `@vellium/cli`.

## Requirements

- Node.js `>=22.18.0`.
- Windows arm64.

## Install

Install the user-facing CLI:

```sh
npm install -D @vellium/cli
```

Build and run an app:

```powershell
npx vellium build
.\dist\my-app.exe
```

`vellium build` writes `dist/my-app.exe`; replace `my-app` with the app name.

For Vite live development, install `@vellium/vite-plugin` and run `npx vellium dev`.

If npm skipped this platform package with `--omit=optional`, restore optional dependencies with `npm install --include=optional -D @vellium/cli`, or install both packages explicitly:

```sh
npm install -D @vellium/cli @vellium/cli-win32-arm64
```

## License

MIT — see [LICENSE](./LICENSE). The binaries include third-party software;
[THIRD_PARTY_NOTICES.txt](./THIRD_PARTY_NOTICES.txt) lists it with its licences.
