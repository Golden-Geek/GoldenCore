# TypeScript panel starter

This package adds a Counter node and a dockable editor to any Golden app that
enables extensions and accepts extension nodes in a container. The editor uses
the node's ordinary `Int` parameter and Golden's undo history.

Install the pinned npm dependencies with `npm ci` at the Golden repository root.
Run the following commands from this example directory.

```sh
npm run build
npm run validate
npm run pack
```

Install `counter-panel.golden-extension` with your app's `--install-extension`
flag. For development, launch with `--extension-dev` pointing to the example's
`dist` directory. Add a Counter in the app, select it, and choose **Extensions →
Counter Editor** from the dock group's **Add panel** menu.

Import `connectExtensionPanel` from `golden_ui/extensions/panel` in your own
TypeScript bundle. `observeTarget` reports the selected compatible node and its
typed parameters. `edit` applies a list of typed changes as a single Golden edit.
`select` focuses an authored parameter in the workbench. A panel can call `invoke`
for operations declared in its manifest when the host supports WebAssembly.
Use `observeVisibility` to pause editor updates while another dock tab is active.
[Rust WebAssembly starter](../../../golden_extension_runtime/examples/operation-starter)
