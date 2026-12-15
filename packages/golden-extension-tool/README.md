# Golden extension author tools

Export the SDK from the host you plan to target.

```sh
my-host --export-extension-sdk ./host-sdk
golden_extension inspect ./levels --host ./host-sdk/sdk.json
golden_extension pack ./levels --out ./levels.golden-extension --host ./host-sdk/sdk.json
golden_extension validate ./levels.golden-extension --host ./host-sdk/sdk.json --json
```

The project entry is `extension.ts` with a default export of
`defineExtension({ ... })` from `@golden/sdk`. Metadata accepts literal
objects, arrays, primitive values, referenced local literal constants, and
`schema` constructors imported from the SDK. Handler bodies can import local
or installed modules. Project configuration and package scripts play no part
in the build.

List individual `assets` paths to copy them into the archive. Declare each
browser entry under `ui` with an `entry` path and a `path` such as
`ui/panel.js`. Browser entries bundle separately and can use DOM types.
`--debug` keeps project-relative source maps in the archive.

Use `--dependency publisher.golden-extension` for each selected publisher.
The compiler reads its contracts from the validated archive.
`golden_extension publisher-sdk ARCHIVE OUTPUT-DIRECTORY` exports declarations
and data examples for independent TypeScript projects.

Inspection and validation report archive structure, compatibility with the
selected host and revisions, and unverified preparation. The actual host
prepares the package at activation. A failed build leaves an existing archive
in place.

Run `golden_extension --help` for arguments. `--json` emits reports or
diagnostics with Golden error codes. Invalid commands and failed validation
exit with status 2. Source diagnostics include a file, line, column and
recovery action when available.

The tool looks for its Golden archive backend in its `bin` directory. When
running from the source tree, set `GOLDEN_EXTENSION_ARCHIVE` to the compiled
`golden_extension_archive` binary for the platform.
