# Golden extension packages

A package has one `extension.json` manifest and any local panel, WebAssembly, shader, or
asset files it needs. Keep its build output in a dedicated directory. Golden uses the same
validation for that directory and for a portable `.golden-extension` file.

```sh
cargo run --locked -p golden_extensions --bin golden_extension -- validate path/to/dist
cargo run --locked -p golden_extensions --bin golden_extension -- pack path/to/dist example.golden-extension
cargo run --locked -p golden_extensions --bin golden_extension -- validate example.golden-extension
```

An application enables extensions through `ProjectLifecycle::extension_capabilities` and
declares the major versions of its public APIs and the extension points it supports. Desktop
and built-in headless launches use the `extensions` directory under the app data directory.
Standalone transport hosts can attach an explicit `ExtensionHostConfig` to `UiServerConfig`.

Desktop applications using the Golden workbench can expose **File → Manage Extensions**
by allowing the `extension_library` command in the main window's desktop permissions.
The manager installs local archives, lists installed versions, and removes packages from
the app's store. Reopen the app to activate changes to the startup catalog.

Run the app with `--install-extension FILE` to install a validated local archive and exit.
`--extension-dev PATH` adds a developer directory for a single launch and can be repeated.
The host discovers packages once and reports per-package diagnostics. An installed package
takes precedence over a developer directory with the same ID. Each package snapshot owns
its file bytes for the host session. New and Open use the same snapshot.
[CPU operation runtime and Rust starter](../golden_extension_runtime)

For declarative nodes, add `golden_core::extensions::ExtensionNode` to the application's
node enum. A container that lists `ExtensionNode::NODE_TYPE` in its accepted item kinds
exposes the discovered node types through its ordinary catalog. Each instance contains Golden folders and parameters,
with declaration paths made from manifest field IDs. Its saved identity and children
survive missing packages. Check `ExtensionNodeIdentity::availability` against the active
catalog before invoking package behavior.

```json
{
  "manifestVersion": 1,
  "id": "example.tools",
  "name": "Example Tools",
  "version": "1.0.0",
  "requires": { "golden.extensions": 1 },
  "nodes": [
    {
      "id": "counter",
      "label": "Counter",
      "schemaVersion": 1,
      "fields": [
        { "kind": "parameter", "id": "value", "label": "Value", "default": { "Int": 0 } }
      ]
    }
  ]
}
```

Persist qualified contribution IDs such as `example.tools:counter`. The package release version
uses SemVer, while each node schema has its own integer version. Panel declarations name the
package-local node types and operations the panel needs. App contributions name an extension
point and provide a definition that the app interprets.

A package with a panel can require `golden.extensions.panels` version `1`. The authenticated
`/api/ui/extension-panels` catalog returns each panel's qualified ID, label, sandboxed HTML
entry URL path, and declared node and operation IDs. Use the qualified ID to restore a panel.
The entry path is generated for the current host session. Browser clients use `POST` to
send the origin that authorized their session. Native clients can also use `GET`.

Panel HTML can load relative scripts, styles, fonts, images, and data from its own package.
Package HTML runs in an opaque-origin sandbox. Package asset URLs grant access to those bytes
and carry no Golden session credentials.
[TypeScript panel starter](examples/panel-starter)

To open an installed editor from application UI, pass `extensionPanelRequest(panelId,
targetUuid)` from `golden_ui/extensions/panel` to the workbench panel controller. The target
UUID is optional. Panels opened from the dock menu follow workbench selection.

Panels can require `golden.extensions.panel-controls` version `1` and call
`panel.showControls({ inspector: ['brush'], outliner: ['strokes'] })` to add native
controls next to their custom content. `inspector` lists schema-relative parameter and
folder paths to show with the standard Golden Inspector. `outliner` lists collections
whose live records should appear as selectable Outliner rows. The controls follow the
panel's target and edit the same nodes as the main workbench.

Use lowercase ASCII letters, numbers, periods, underscores and hyphens in file names, with
forward slashes between path components. The same names must work on Windows, macOS and Linux.
Packages support up to 512 file and directory entries and 32 MiB of file contents.

### Ordered records

Declare a field with kind `collection`, an ID, a label, a `rowLabel`, a `maxRows`
limit, and the fields for each row. Packages that author records can require
`golden.extensions.records` version 1. Collection containers and rows are standard
Golden folders. Their children can be typed parameters, folders, or nested collections.

Call `panel.appendRecord(targetUuid, collectionPath, { values, collections })`
from a package panel. Supply declaration paths relative to the row for its values
and nested collections. Omitted values use the schema defaults. The whole row
is validated before insertion and commits in one undo step. App automation can use
the same `append-record` operation in the `golden.extensions` namespace with
`UiAppendExtensionRecord`. Projects retain the rows and their typed values when the
package is unavailable.
