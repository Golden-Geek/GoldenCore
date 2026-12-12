# Non-media extension workbench fixture

Run the browser fixture from the Golden repository root after installing the pinned
npm dependencies and a Chromium browser. On Windows the runner uses Edge by default.

```sh
cargo test-fast --locked -p golden_transport_server --features extension-operations --test extension_startup installed_extension_works_in_the_non_media_workbench -- --ignored --nocapture
```

On Windows, run the same package and workbench through Golden's standard native
desktop and headless startup.

```powershell
cargo build --locked -p golden_core --features extension-operations --example extension_desktop_fixture
node packages/golden-ui/tests/browser/extension-workbench-native.mjs target/debug/examples/extension_desktop_fixture.exe
```

The runner packs and installs a Counter extension into a temporary app profile. It
opens the native editor, edits two typed parameters in one history step, and verifies
that the sandboxed panel cannot change the native window state. It saves the project,
reopens it with the package absent, then reinstalls the package and verifies that the
same node and docked editor recover. The headless run uses the installed package through
the authenticated project, edit, and operation APIs. The desktop example uses a Tauri
test context for package metadata and runs the normal Wry window and Golden host.
[Playwright WebView2 automation](https://playwright.dev/docs/webview2)
