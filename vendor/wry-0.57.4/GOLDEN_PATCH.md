# Wry Windows file-drop interoperability patch

This is the library source of crates.io `wry` 0.57.4 under its original Apache-2.0/MIT
licenses. Golden's desktop host uses the Tauri 2.12 stack with WebView2 0.39.1 and Windows
bindings 0.62.2. The only runtime patch treats `E_INVALIDARG` from Wry's string IPC reader
as an ignored non-string message. This lets Golden's separate WebView2 handler receive
object messages with native file objects. Ordinary string IPC and other errors are unchanged.

This version includes upstream [Wry #1795](https://github.com/tauri-apps/wry/pull/1795).
The old teardown backport is no longer needed. Its native regression is retained under
`src/webview2/tests/`. It exercises callback removal before reentrant focus messages and
checks repeated detach and ordinary WebView destruction. MapGyver's native file-drop
fixture covers the interoperability patch through the bundled workbench.

Run `tests/run-windows.ps1 -ManifestTool <Windows-SDK-x64-mt.exe>` for software tests,
then add `-Native` for the WebView2 regression. The standalone harness embeds the same
Common Controls v6 manifest dependency as the desktop host. The excluded vendor package
uses `tests/Cargo.lock` for that harness. The workspace lockfiles govern production.

The normalized manifest omits unpackaged examples and example-only dependencies. The
library's runtime dependencies and features are unchanged from the published crate.
