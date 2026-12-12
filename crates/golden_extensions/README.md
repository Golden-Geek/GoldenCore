# Golden extension packages

A package has one `extension.json` manifest and any local panel, WebAssembly, shader, or
asset files it needs. Keep its build output in a dedicated directory. Golden uses the same
validation for that directory and for a portable `.golden-extension` file.

```sh
cargo run --locked -p golden_extensions --bin golden_extension -- validate path/to/dist
cargo run --locked -p golden_extensions --bin golden_extension -- pack path/to/dist example.golden-extension
cargo run --locked -p golden_extensions --bin golden_extension -- validate example.golden-extension
```

An application supplies an `ExtensionStore` location, the major versions of its public APIs,
its supported extension point IDs, and any developer directories the user explicitly selected.
It can install a validated archive into the store. Discover once at startup to get active
packages and per-package diagnostics. An installed package takes precedence over a developer
directory with the same ID. Each package snapshot owns its file bytes for the host session.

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

Use lowercase ASCII letters, numbers, periods, underscores and hyphens in file names, with
forward slashes between path components. The same names must work on Windows, macOS and Linux.
Packages support up to 512 file and directory entries and 32 MiB of file contents.
