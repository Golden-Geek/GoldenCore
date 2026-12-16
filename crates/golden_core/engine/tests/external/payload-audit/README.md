# Payload Audit native extension

Payload Audit hashes a private file shipped with its native executable. The
`audit` method publishes the result as an `audited` event. A `wait` call waits
for the next audit and supports cancellation. Two builds return different
revision numbers with the same file checksum.

The standalone Cargo project uses the public `golden_extensions` and
`golden_io` APIs from a published revision. From Golden, pass a fresh directory
outside the checkout, a [packaged author tool](../../../../../../packages/golden-extension-tool/README.md),
and the host description exported by the application.

```powershell
node crates/golden_core/engine/tests/external/payload-audit/build-archives.mjs $authorDirectory $toolDirectory $hostDescription
$env:GOLDEN_PAYLOAD_AUDIT_ARCHIVES = $authorDirectory
cargo test-fast --locked -p golden_transport_server --lib standalone_payload_audit_delivers_events_and_fences_updates_and_shutdown -- --ignored --nocapture
```

MapGyver's `apps/mapgyver/tests/headless/native-extension-launch.mjs` accepts
the MapGyver executable, `audit-v1.golden-extension`, and a fresh evidence
directory. It exercises review, digest confirmation, activation and orderly
shutdown in an isolated local profile.
