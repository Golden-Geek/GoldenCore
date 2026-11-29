# Golden browser runtime

The optional runtime hosts sandboxed, windowless CEF pages. It exchanges versioned JSON records
over the private inherited pipes. On Windows, it offers an owned D3D11 texture from each visible
page and retains it until the host acknowledges the offer. A host duplicates the handle from
the helper process and releases the offer after its copy completes. Two outstanding offers per
page bound native retention when a consumer slows down.

From this directory, build with the pinned Rust toolchain and `cargo build --locked --lib`.
The Windows CEF SDK build needs CMake, Ninja, and the Visual C++ and LLVM tools. The CEF dependency
prepares the matching SDK during this separate build. Point `stage-windows.ps1` at the extracted
SDK path reported by `cef-dll-sys`, the built `golden_web_runtime.dll`, and a new staging directory.
To reuse an extracted SDK on subsequent builds, set `CEF_PATH` to that directory.
The script stages the official console sandbox bootstrap as `golden_web_runtime.exe` so the host
can supply command pipes. The helper requires an absolute `GOLDEN_WEB_PROFILE_ROOT` and uses
Chromium's `--use-adapter-luid=high,low` option to match the host's renderer adapter.

Run `cargo test --locked --lib` for the pipe checks. To test the sandboxed runtime on a Windows GPU,
set `GOLDEN_WEB_RUNTIME_EXE` to the staged bootstrap and run
`cargo test --locked --test windows_smoke -- --ignored --nocapture`.

On macOS, build the native executable with CMake, Ninja, and Xcode. Use
`MACOSX_DEPLOYMENT_TARGET=13.0 cargo build --locked --bin golden-web-helper --target aarch64-apple-darwin`
for Apple silicon or `--target x86_64-apple-darwin` for Intel. Pass the resolved CEF SDK
directory, the built executable, and a new staging directory to `python3 stage-macos.py`.
The script prints the executable path. It stages the framework and CEF's renderer, GPU,
and other sandboxed subprocess bundles with their relative framework links.
[CEF macOS bundle requirements](https://github.com/chromiumembedded/cef/blob/master/docs/general_usage.md#macos)

In a native desktop session, point `GOLDEN_WEB_PACKAGE_ARCHIVE` and `GOLDEN_WEB_PACKAGE_PINS`
at the output of `pack.py`. From the Golden workspace, use
`cargo test --locked -p golden_video --features web-install,web-macos --test web_install installed_archive_starts_through_the_standard_launcher -- --ignored`
to test verified installation, offline reuse, and startup. Then point `GOLDEN_WEB_RUNTIME_EXE`
at the staged or installed executable and use
`cargo test --locked -p golden_video --features web-macos-import --test web_renderer the_installed_helper_reaches_render_output_and_reuses_frame_slots -- --ignored`
to test CEF page pixels, Metal import, and frame slot reuse.
