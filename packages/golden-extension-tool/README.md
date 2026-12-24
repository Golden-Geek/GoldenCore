# Golden extension author tools

Export the SDK from the host you plan to target.

```sh
my-host --export-extension-sdk ./host-sdk
golden_extension create levels --id studio.levels --host ./host-sdk/sdk.json --starter level
golden_extension test ./levels --host ./host-sdk/sdk.json
golden_extension inspect ./levels --host ./host-sdk/sdk.json
golden_extension pack ./levels --out ./levels.golden-extension --host ./host-sdk/sdk.json
golden_extension validate ./levels.golden-extension --host ./host-sdk/sdk.json --json
```

The Level starter requires the Level fixture host. To start from another
QuickJS-enabled host, omit `--starter level` for the greeting command starter.
The generated project includes its own host declarations and an SDK tarball
with a lockfile. Editor dependencies install with
`npm ci --offline --ignore-scripts` from the generated project.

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

Use the SDK's `presentation` fields to add searchable card information, a
project website, an icon, and screenshots. List the icon and screenshot paths
in `assets` so they ship with the revision. The Golden Extension SDK README
describes the fields and image limits.

Use `--dependency publisher.golden-extension` for each selected publisher.
The compiler reads its contracts from the validated archive.
`golden_extension publisher-sdk ARCHIVE OUTPUT-DIRECTORY` exports declarations
and data examples for independent TypeScript projects. Add `--host SDK` and
one `--dependency ARCHIVE` per selected dependency to verify compatibility
before writing. With `--json`, the verified result includes the host digest
and selected dependency revisions. Without a host only archive structure is
checked.

## Build a decision chain

The four QuickJS starters use separate projects. Each dependent starter reads
one direct publisher archive to find its owner and check the example signature.
Use any package IDs you control. Keep the corresponding filenames in sync.
Run these commands in the directory containing the host export.

```sh
golden_extension create math --starter publisher --id studio.math --host host-sdk/sdk.json
golden_extension pack math --out studio.math.golden-extension --host host-sdk/sdk.json
golden_extension publisher-sdk studio.math.golden-extension math-sdk --host host-sdk/sdk.json

golden_extension create pipeline --starter composite --id studio.pipeline --host host-sdk/sdk.json --dependency studio.math.golden-extension
golden_extension pack pipeline --out studio.pipeline.golden-extension --host host-sdk/sdk.json --dependency studio.math.golden-extension
golden_extension publisher-sdk studio.pipeline.golden-extension pipeline-sdk --host host-sdk/sdk.json --dependency studio.math.golden-extension

golden_extension create scale --starter leaf --id studio.scale --host host-sdk/sdk.json --dependency studio.pipeline.golden-extension
golden_extension pack scale --out studio.scale.golden-extension --host host-sdk/sdk.json --dependency studio.pipeline.golden-extension

golden_extension create reader --starter consumer --id studio.reader --host host-sdk/sdk.json --dependency studio.math.golden-extension
golden_extension pack reader --out studio.reader.golden-extension --host host-sdk/sdk.json --dependency studio.math.golden-extension
```

The publisher declares an integer transform. The composite implements it and
publishes a scale decision. The leaf doubles the value. Run the generated
provider tests using the commands in each README. The publisher only declares
a contract and the consumer runs as a service, so these two use host checks.

Install the archives in the order above. Approve the consumer's `calculate`
service permission. From the host call `studio.reader.calculator@1` method
`calculate` with `{"route":"studio.pipeline:increment","value":3,"scale":true}`.
The result is `{"status":"ok","value":7}`. With scaling off the result is 4.
The consumer has no dependency on either provider. An absent transform returns
`unavailable`. Requesting scaling with zero or multiple candidates returns
`choose-scale`. A production chooser can present the available options and
pass the selected handle within the same session.

## Verify and develop

Inspection and validation report archive structure, compatibility with the
selected host and revisions, and unverified preparation. The actual host
prepares the package at activation. A failed build leaves an existing archive
in place.

The explicit `test` command builds in a temporary directory and runs
`tests/cases.json` through the bounded QuickJS runtime. Each case names a
contribution, an input and the expected JSON. It uses a fresh guest and a fixed
clock. The runner checks the actual input and result against the contract
schemas and tests data-only proposals without a live project.

For live development in the desktop app, open **File → Manage Extensions →
Development**, enter the package ID, and choose **Start Development**. For a
package that needs permissions, review its installed revision first and
select the scopes to approve for the development session. Copy the connection
address from the Development tab. The headless host accepts
`--show-output --extension-dev studio.levels` and prints the address after
`GOLDEN_EXTENSION_DEVELOPMENT=`.

```sh
golden_extension dev ./levels --connect "$DEVELOPMENT_ADDRESS"
```

The address authorizes development for the selected package. The
tool reads that host's SDK, watches the project's source files and declared
assets, and submits each successful build with source maps. After an edit it
waits 75 ms for additional changes. A failed build leaves the current package
running. The Development tab shows the failure and its source location when
available. Choose **Stop Development** to close the listener and restore the
installed selection. Disconnecting the author tool also restores the
installed selection. A subsequent connection opens a fresh development lifetime.

With `dev --json`, each successful revision includes `authorTimingMs` when
the tool submitted the archive. It reports the debounce delay, worker build
time, final archive validation and write time within that build, and the
round trip from archive submission to the host reply. Hosts that include
`hostTimingMs` report preparation and commit durations inside that round trip.
These are elapsed milliseconds measured by the tool and host separately.

Run `golden_extension --help` for arguments. `--json` emits reports or
diagnostics with Golden error codes. Invalid commands and failed validation
exit with status 2. Source diagnostics include a file, line, column and
recovery action when available.

The tool looks for its Golden archive backend in its `bin` directory. When
running from the source tree, set `GOLDEN_EXTENSION_ARCHIVE` to the compiled
`golden_extension_archive` binary and `GOLDEN_EXTENSION_TEST` to the compiled
`golden_extension_test` binary for the platform.
