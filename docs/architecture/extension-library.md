# Extension library integration

The desktop host uses `HostServices::with_extension_catalog` with the HTTPS feed,
trusted public keys and an embedded signed seed supplied by the app. The shared
catalog is a `golden.catalog/1` index. A registration may declare `apps` as a
list of Golden host SDK IDs. Existing registrations without app IDs continue to
use host compatibility checks. The manager filters on app ID and available host
capabilities before displaying catalog releases. The installation solver checks
the exact archive and dependency graph before preparing a review.

Use `OfficialCatalog::with_cache_namespace` before opening the app data directory
when switching publication streams. Independent feeds can advance their sequence
numbers separately, even when they share trusted signing keys.

The desktop manager lists versions for public GitHub repositories with uploaded
`.golden-extension` release assets and for Git servers with a Golden release
index. The normal install plan handles exact versions and prereleases, and the
workbench reports newly available stable repository releases in its header and
Logger.

To receive a web install request, configure a desktop scheme under
`plugins.deep-link.desktop.schemes` in the app’s Tauri config and add the
`take_extension_install_link` command to the main workbench capability. Use a
scheme specific to the app. The host opens or focuses the application and makes
the latest request available to the workbench. A link can populate the GitHub
repository and the exact SemVer in the install form or start a review for an
exact package from the signed catalog. The catalog package ID distinguishes
packages that share a publisher repository and release tag. The workbench
requires the user's review and approval.

```text
<scheme>://extensions/install?repository=<encoded HTTPS GitHub URL>&version=<encoded SemVer>
<scheme>://extensions/install?package=<encoded catalog package ID>&version=<encoded SemVer>
```
