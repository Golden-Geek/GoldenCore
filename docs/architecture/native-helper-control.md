# Native helper control protocol review

The [system integration brief](https://github.com/Golden-Geek/MapGyver2/blob/f06e4f924fd7b0d2c8809232fac5d9ca897cc8fc/docs/plan/mapgyver-extension-host.md)
and [redesign plan](https://github.com/Golden-Geek/MapGyver2/blob/98e1d3cd7852858f0611f8b96b07531477cb73c1/Extension%20Redesign%20PLAN.md)
assign package admission, protocol, platform ownership and retirement to Golden.
Applications supply their own routes and product behavior. This checkpoint
verifies control framing and negotiation through an in-memory stream.

## Authority at launch and dispatch

| Surface | Required authority |
| --- | --- |
| Executable launch | Local approval of the archive digest, selected OS and architecture variant, executable digest and normalized privilege scopes. Resolve the entry and private dependencies from the verified archive. Require a fresh approval after changes to the archive, executable or privileges. Show that the executable runs with the user's OS privileges. |
| Services and events | Match the direction, contract, method or event, and schema digest against routes admitted for the selected generation. Check grants, live owner, payload limits and the route schema again at dispatch or delivery. |
| Project reads, writes and commands | Use the node, field and action scopes of the receiving app. Validate proposed side effects through the ordinary Golden actor. Project documents, panels and helpers cannot grant native trust or expand their grants. |
| File, network and device brokers | Bind the grant to the selected root and access mode, endpoint or device. Own quotas, cancellation and revocation in the host. A native executable running with the user's privileges can also access OS facilities directly. |
| Shared streams and external GPU handles | Require separate sharing grants and negotiate a backend, format, capacity, adapter identity and synchronization. Host leases hold mappings and imported resources until release or verified retirement. |

Use the [package manifest](../../crates/golden_extensions/src/package.rs)
for platform variants and declared files. Distribution review must cover the selected
binary, private libraries and notices. Decline a variant when a deployment dependency or
owner proof is unavailable.

## Control wire v1.0

Each frame carries a 32-bit little-endian byte count followed by that many UTF-8 JSON bytes.
Both peers reject duplicate keys, unknown envelope fields, truncated frames and trailing
JSON data. The hard ceiling is 256 KiB, 16 value levels and 4,096 values. Post-handshake
frames use the smaller negotiated byte ceiling. Decimal strings carry full-width request,
stream, heartbeat and generation identifiers.

The helper starts with `hello` on its inherited endpoint. It offers a protocol range,
transport features, schema fingerprints and its receive window. The host chooses the
highest common minor of the same major, requires all mandatory features on both sides,
and intersects the offered routes with the host's approved route policy. An approved
route with a missing or different fingerprint fails negotiation. Each fingerprint is
SHA-256 over the canonical JSON pair `[inputSchema, outputSchema]`. Events use a null
output. Only `accept` carries the package, archive digest, variant and generation
stamped from the host's launch record. Approval is independent of the wire handshake.
Both endpoints enforce a five-second handshake deadline. The typed Rust control codec
and generated SDK declarations share the same message definitions. See the
[protocol source](../../crates/golden_extensions/src/native_helper/mod.rs) and
[language-neutral fixture](../../crates/golden_extensions/tests/fixtures/native-control-v1.json).

Before any process launch, the session owner needs to keep a bounded request ledger and
reserve reply capacity. Requests use direction-scoped IDs and a remaining monotonic
timeout. Queue and in-flight work consume frame and byte credit. Reserve capacity for
cancellation and shutdown independently of work credit. Cancellation completes the
caller's wait once and retains the resources until a matching completion or retirement
proof. A disconnected or malformed peer closes routes, fails pending calls once and
revokes its generation. Heartbeats run each second with an unhealthy threshold of three
misses. Allow two seconds for graceful shutdown before owned termination. Retry is an
explicit action after cleanup. Bulk data and native handles use separately negotiated
streams with release and retirement evidence.

## Platform support

| Platform | Ownership design and current availability |
| --- | --- |
| Windows | Golden IO already creates children suspended in an owned Job Object and tracks descendants. A future adapter must pass only the private child endpoint in the explicit handle list and verify membership and retirement before reuse. Native extensions remain unadvertised. [Job Objects](https://learn.microsoft.com/en-us/windows/win32/procthread/job-objects) · [Process handle inheritance](https://learn.microsoft.com/en-us/windows/win32/procthread/inheritance) |
| Linux | An unnamed socket pair with close-on-exec defaults can carry IPC. A dedicated cgroup v2 is a candidate for an owned process tree where deployment permits its use. Verify attachment before any helper work and verify the group is empty before reuse. Native extensions remain unadvertised. [Linux socketpair](https://man7.org/linux/man-pages/man2/socketpair.2.html) · [Linux cgroup v2](https://www.kernel.org/doc/html/latest/admin-guide/cgroup-v2.html#core-interface-files) |
| macOS | An unnamed socket pair can carry IPC. A process group alone leaves descendant retirement unproven. A separate owner and a termination test are required before launch support. Native extensions remain unadvertised. [Apple socketpair](https://developer.apple.com/library/archive/documentation/System/Conceptual/ManPages_iPhoneOS/man2/socketpair.2.html) · [Apple process groups](https://developer.apple.com/library/archive/documentation/System/Conceptual/ManPages_iPhoneOS/man2/setpgid.2.html) |

Acceptance requires independent packages for a service or device integration and a GPU
producer with a native editor. Exercise changed-binary trust, disconnect under load,
grant revocation, outstanding resources and descendant retirement before advertising
any platform.
