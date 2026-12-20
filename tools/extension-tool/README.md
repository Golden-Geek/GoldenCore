# Packaging the Golden extension tool

Use the Golden workspace's pinned Node and npm with its locked dependencies.
Build the archive backend and bounded author-test runner for the current
platform.

```powershell
cargo build --locked -p golden_extensions --bin golden_extension_archive -p golden_extension_test
npm run pack:extension-tool -- target/debug/golden_extension_archive.exe target/debug/golden_extension_test.exe ../golden-author-tool --node-license $NodeLicense
```

Set `$NodeLicense` to the license file from the pinned Node release. For
Unix builds, use the same command with the native paths without `.exe`.
When the assembler receives the Node license, it includes the pinned Node
executable. Without that flag, the launcher uses Node from `PATH`.

The output includes the CLI, native backends, compiler, bundler, SDK tarball,
launcher and a SHA-256 inventory. Copy the full directory to use it offline.
Add it to `PATH` or run its `golden_extension` launcher by path. The shipped
SDK tarball makes a generated project's npm lockfile installable offline.

On the desktop, use **File → Create Extension…** and enter a package ID.
Choose the portable tool directory when prompted, then choose a parent
folder for the project. The action exports the running host's SDK into the
generated starter. A host can provide the bundle in its `golden-author-tool`
resource directory or set `GOLDEN_EXTENSION_TOOL_ROOT` to an existing bundle.
When using the shared Golden desktop host, allow `create_extension` and
`manage_extensions` in the main workbench window's Tauri permissions.

Use **File → Manage Extensions… → Install from File** to approve the selected
archive's declared scopes and activate it. Installing a replacement revision
approves its scopes and switches to it in the same action. You can later revoke
scopes or disable the package in the manager. Archives with native helpers use
the exact-payload trust review. **Registry** shows registered contracts and
their available implementations. To capture the same registry from a
local launch, pass `--export-extension-registry PATH`. The output is taken
after restoring the profile and applying earlier extension launch operations.

The assembler builds a fresh directory from the supplied binaries and the
locked workspace dependencies. File times and permissions are normalized so
the same inputs produce the same inventory and bytes in a different location.
