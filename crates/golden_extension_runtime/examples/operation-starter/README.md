# Rust extension operation starter

From this directory, install Rust's WebAssembly target for the workspace's pinned toolchain and
build the package:

```sh
rustup target add wasm32-unknown-unknown
npm run build
npm run validate
npm run pack
```

The package provides `example.operations:increment`. Its input and output are JSON integers.
It returns `null` for invalid input. The installed archive is `counter.golden-extension`.
For local development, point the host's developer-folder setting at `dist`.
