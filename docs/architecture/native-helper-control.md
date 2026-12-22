# Native helper control protocol review

The [system integration brief](https://github.com/Golden-Geek/MapGyver2/blob/f06e4f924fd7b0d2c8809232fac5d9ca897cc8fc/docs/plan/mapgyver-extension-host.md)
and [redesign plan](https://github.com/Golden-Geek/MapGyver2/blob/98e1d3cd7852858f0611f8b96b07531477cb73c1/Extension%20Redesign%20PLAN.md)
assign package admission, protocol, platform ownership and retirement to Golden.
Applications supply their own routes and product behavior. This checkpoint
verifies control framing, negotiation and bidirectional request accounting through
in-memory streams.

## Authority at launch and dispatch

| Surface | Required authority |
| --- | --- |
| Executable launch | Local approval of the archive digest, selected OS and architecture variant, executable digest and normalized privilege scopes. Resolve the entry and private dependencies from the verified archive. Require a fresh approval after changes to the archive, executable or privileges. Show that the executable runs with the user's OS privileges. |
| Services and events | Match the direction, contract, method or event, and schema digest against routes admitted for the selected generation. Check grants, live owner, payload limits and the route schema again at dispatch or delivery. |
| Project reads, writes and commands | Use the node, field and action scopes of the receiving app. Validate proposed side effects through the ordinary Golden actor. Project documents, panels and helpers cannot grant native trust or expand their grants. |
| File, network and device brokers | Bind the grant to the selected root and access mode, endpoint or device. Own quotas, cancellation and revocation in the host. A native executable running with the user's privileges can also access OS facilities directly. See [local file authority](#local-file-authority). |
| Shared streams and external GPU handles | Require separate sharing grants and negotiate a backend, format, capacity, adapter identity and synchronization. Host leases hold mappings and imported resources until release or verified retirement. |

Use the [package manifest](../../crates/golden_extensions/src/package.rs)
for platform variants and declared files. Each native target identifies one entry and
its private dependencies in the archive file table. The trusted local manager presents
the selected target, checked file sizes and digests, and normalized declared privileges
for approval. The local profile persists the decision for the archive digest and this
exact target. Ordinary grants cannot create native trust. Revocation uses the same
profile lock as launch admission. Admission reopens and verifies the archive and
borrows the approved entry and its dependencies through the publication lock.
Distribution review must cover the selected binary, private libraries and notices.
Decline a variant when a deployment dependency or owner proof is unavailable.

## Local file authority

The local application calls `ExtensionManager::bind_file_root` with a staged
package selection, a declared file scope, an explicitly chosen directory,
and a read or write mode. Bindings live in the host session. The installed
grant stays in the local profile, and approval alone leaves the root unbound.
Only a trusted app call through `start_published_service_with_file_scopes`
supplies those scopes to a QuickJS publisher. A service marked `localResource`
requires this entry point for mutation. Read-only services can receive file
read authority through the same entry point. Nested calls and activation
receive no file authority.

`ctx.resources.openFile` accepts a relative path and returns a handle for the
current invocation. The filesystem owner opens directories by capability,
rejects symlinks and aliased files, and checks the caller, publisher, and root
lifetimes again before IO and before publishing a write. Reads and writes
use chunks of at most 4 KiB, four open files per invocation, and at most a
256 KiB draft per writer. A writer's `close` commits a staged same-directory
replacement. `discard`, cancellation before commit, and invocation retirement
reclaim drafts. A replacement has fresh file metadata. Revoking the file grant
also clears its local root selection.
[Filesystem capability](https://docs.rs/cap-std/4.0.3/cap_std/fs/struct.Dir.html)
· [Production fixture](../../crates/golden_core/engine/tests/extension_file_broker.rs)

## Local network authority

The host prepares an `HttpEndpoint` with an exact HTTP(S) URL, socket address,
and GET or POST method. `ExtensionManager::bind_http_endpoint` binds it to a
declared network scope for the exact staged package. A trusted local action
supplies approved scopes with `start_published_service_with_resources`.
Only a service marked `localResource` can use a POST binding. Nested calls
and registration receive no endpoint authority.

`ctx.resources.openHttp(scope)` creates a handle for the current call. The
guest can submit bytes and read the status and response bytes. Destination,
method, and headers come from the binding. The worker dials the pinned peer,
verifies HTTPS for the bound hostname, disables ambient proxy settings,
redirects, and retries, and closes each connection. HTTPS uses system trust
by default. A host-selected private CA becomes the sole trust root for its
endpoint and keeps hostname verification.
[HTTP client configuration](https://docs.rs/reqwest/0.13.4/reqwest/struct.ClientBuilder.html)

Each body is bounded to 64 KiB, with up to four open handles per call and one
pending request per handle. The network worker enforces an independent
deadline no later than the service call's deadline. Handle close, call
cancellation, scope revocation, and endpoint changes abandon pending I/O and
suppress late replies. A request already delivered to its peer can have an
external effect. The broker never replays it.
[Production fixture](../../crates/golden_core/engine/tests/extension_network_broker.rs)

## Local device authority

The trusted application selects a device and owns its live `DeviceConnection`.
It binds that connection and an access mode to a declared device scope for the
exact staged package using `ExtensionManager::bind_device`. The local action
supplies approved scopes with `start_published_service_with_resources`.
An unplugged or closed connection expires. Reopening hardware with the same
identifier creates a new connection and requires a new binding.

`ctx.resources.openDevice(scope)` opens a call-scoped handle. `receive()` waits
for the next packet published after opening. `send()` requires write access and
the `localResource` service effect. The guest supplies bytes and never chooses
the physical destination. The host processes addressed commands on its device
owner with `DeviceWrite::apply`, which checks authority at dispatch and before
replying. A device adapter runs off the actor, checks the guard before deferred
effects, and uses the remaining deadline to bound waits.

Packets are capped at 4096 bytes. A connection retains at most 32 events for
open readers and queues at most 16 commands with one active write. A lagging
reader receives `revision_conflict` and resumes with newly published events.
Close, cancellation, grant revocation and connection withdrawal invalidate
pending operations. A command that already reached hardware can have an
external effect. The broker never replays it.
[Production fixture](../../crates/golden_core/engine/tests/extension_device_broker.rs)

## Control wire v1.3

Each frame carries a 32-bit little-endian byte count followed by that many UTF-8 JSON bytes.
Both peers reject duplicate keys, unknown envelope fields, truncated frames and trailing
JSON data. Frames allow up to 256 KiB and 16 value levels. Dense arrays can use
the whole byte budget without a separate count limit. Post-handshake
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

## Shared streams

The optional `shared-stream` feature requires v1.2 and a control frame limit of
at least 512 bytes. Older sessions can still operate their negotiated service and
event routes. The host offers a broker-owned mapping with an increasing key,
approved scope, format, slot layout and overflow policy. The helper confirms the
format and mapping before producing frames. Each session admits up to four streams
and 64 MiB of mapped storage, with at most eight fixed slots per stream.

Only slot indices, used lengths and sequences cross the control channel. The
helper writes to a free slot, announces readiness and waits for release of that
exact sequence before reusing the slot. A full stream applies backpressure or
drops the new frame. The host stops delivering frames when it requests close
and returns any slots that cross that request. The helper acknowledges close
after it recovers every slot and detaches the mapping. Unconfirmed reservations
are included in the terminal report for the platform owner to retire. A helper
that initiated shutdown consumes and closes the mapping record for any crossing
offer before declining it.

The [software fixture](../../crates/golden_extensions/tests/native_streams.rs)
uses both control sessions and a fake mapping. The [wire fixture](../../crates/golden_extensions/tests/fixtures/native-shared-stream-v1.json)
shows the control messages independent of the mapping implementation.

Golden IO transfers the mapped object on the private endpoint immediately after
the control session writes its offer. The helper checks the increasing mapping
key before attaching. A transfer failure retires the channel and helper. The
host retains the mapping until acknowledged detach or verified process-tree
exit. The helper owns a writable view and the host copies from a read-only view.
[Golden IO mapping API](../../crates/golden_core/runtime/io/src/owned_process/shared_mapping.rs)

Windows transfers a non-inheritable handle to an anonymous paging-file section
directly into the owned root process. Linux passes a `memfd` whose length is
sealed. macOS passes a POSIX shared memory descriptor, unlinks its name before
transfer, and relies on the kernel's one-time length assignment. Both Unix
platforms pass descriptors with `SCM_RIGHTS`.
[Windows mapping](https://learn.microsoft.com/en-us/windows/win32/api/memoryapi/nf-memoryapi-mapviewoffile)
· [Windows handle duplication](https://learn.microsoft.com/en-us/windows/win32/api/handleapi/nf-handleapi-duplicatehandle)
· [Linux sealing](https://man7.org/linux/man-pages/man2/F_ADD_SEALS.2const.html)
· [XNU shared memory](https://github.com/apple-oss-distributions/xnu/blob/main/bsd/kern/posix_shm.c)

The [owned-process mapping fixture](../../crates/golden_extensions/tests/fixtures/native_shared_mapping.rs)
uses real mappings to verify frames larger than the control limit, slot reuse,
detach, helper death with outstanding slots, and rejection of a mismatched key.

`ProductionRuntime::subscribe_native_stream` accepts a live publisher lease and
an approved shared-stream scope. The native worker offers the capability only
for a generation with a local stream grant. It reserves both its own quota and
the host-wide quota before creating a mapping. The host charges up to 16 streams
and 128 MiB across live and retiring owners, including rounded mapping capacity
and queued copies. Pending offers and streams awaiting detach keep their charge.

The worker copies ready frames into a bounded FIFO away from the app actor.
The consumer takes app-owned bytes and returns the slot. Dropping the consumer
returns unread slots. Revocation fences old consumers and starts retirement.

### D3D11 texture slots

The optional `d3d11-shared-stream` feature starts at v1.3 and negotiates
independently of `shared-stream`, with the same control and slot limits. A
`d3d11` offer adds the exact Windows adapter LUID, width and height. The
`bgra8-srgb-straight` format is single-sample BGRA8 UNORM storage with sRGB
encoding and straight alpha. The full image size must match `slotBytes` and
each ready signal carries that size. The host supplies one texture per slot.
The platform record immediately following the offer contains the 64-bit key and
one 64-bit handle word per slot, all little-endian. Only the paired owned root
receives the non-inheritable NT duplicates. The helper opens them on the exact
adapter and validates the texture description before accepting. A declined or
crossing offer must dispose of all duplicates before its reply.
[Wire fixture](../../crates/golden_extensions/tests/fixtures/native-shared-stream-v1.json)
· [NT shared textures](https://learn.microsoft.com/en-us/windows/win32/api/dxgi1_2/nf-dxgi1_2-idxgiresource1-createsharedhandle)

The producer writes the frame into a wire-free slot under keyed mutex key 0 and releases
to key 1 before sending ready. Golden's ingress worker acquires key 1, copies
into a separate budgeted render pool and observes GPU completion before it
releases to key 0 and sends the wire release. A discarded image still returns
the keyed mutex before wire release, including a frame crossing close. The
owned-process fixture checks actual pixels, adapter mismatch, crossed close
and outstanding-frame retirement on a hardware adapter.
[D3D11 ingress](../../crates/golden_video/src/native/frames/shared_texture_slots.rs)
· [Hardware fixture](../../crates/golden_video/tests/fixtures/native_d3d11_stream.rs)
· [Keyed mutex](https://learn.microsoft.com/en-us/windows/win32/api/dxgi/nf-dxgi-idxgikeyedmutex-acquiresync)

On Windows x64, an application registers an initialized Golden Video renderer
and its storage budget with `ExtensionManager::set_native_d3d11_backend`.
Native workers advertise D3D11 at launch only when this renderer is live and
the package has GPU, shared-stream, and external-handle grants for a common
scope. `ProductionRuntime::subscribe_native_d3d11` checks the exact published
generation and scope again and captures the current renderer lifetime. This
trusted app API exposes an accepted stream as a guarded render source.

GPU allocation, copying, and completion run on a bounded ingress worker, so
heartbeat, replies and close remain on the control owner. Wire release follows
keyed handoff. Live frame overflow drops the newest frame. The owner charges
input and render slots against its own budget and the host-wide budget. Golden
Video also holds its storage charge through the last in-flight render use.
Revocation, adapter loss, changing the renderer binding or dropping the
subscription withdraw pixels from already installed plans. Shared input slots
stay charged until detach or verified tree retirement and GPU completion.
[Managed renderer fixture](../../crates/golden_core/engine/tests/fixtures/native_d3d11.rs)
An expired acknowledgement or failed transfer closes the helper channel and retains
the mapping through verified tree retirement. [Production fixture](../../crates/golden_core/engine/tests/fixtures/native_streams.rs)

## Request accounting

The [session core](../../crates/golden_extensions/src/native_helper/session/mod.rs)
uses increasing request IDs per direction and computes the remaining monotonic timeout
when the request is written. Each call consumes a frame and reserves both its encoded
body bytes and `replyBytes` from the receiver's byte window. The minimum reply
reservation is 128 bytes and the maximum is the negotiated frame limit. Replies
use that reservation. Both directions share a per-session ceiling of 64 work
frames and 2 MiB. The receiver releases its charge after writing the terminal
reply, and the sender releases its charge after reading it. Event credit returns
after the local consumer completes an ordered prefix of received events. Credits
count UTF-8 body bytes, excluding the fixed-length prefix.

Cancellation completes the caller once. A queued call can be removed immediately.
A sent call retains its charge until the terminal response reaches the caller's
session. The [in-memory lifecycle tests](../../crates/golden_extensions/tests/native_session.rs)
cover responses that race cancellation, expired work, credit exhaustion, forged
returns and partial transport failure. Post-acceptance schema validation binds
each route to its negotiated fingerprint. References and resources require broker
admission before a future adapter can expose them.

## Heartbeat and shutdown

The transport owner schedules the session's next deadline on its monotonic clock.
Each side sends a numbered heartbeat every second and echoes the latest received
probe on the control lane. Replies coalesce to at most one per second. Three
missed response windows retire the session with a heartbeat timeout. Old replies
cannot revive the generation.

Either peer can start a two-second graceful shutdown. Admission closes immediately
and queued calls complete as cancelled. Requests and events already crossing the
wire are accounted for without starting new handlers. A peer sends its acknowledgment
after outstanding replies, event credit and shared streams drain. Crossing shutdowns require both
acknowledgments. A timeout produces a terminal report while preserving unresolved
ownership for the platform owner to clean up.

The platform owner will consume the terminal report, close routes, revoke the
generation and verify process and resource retirement before reuse. It must also
enforce the host-wide budget. Retry is an explicit action after cleanup. Bulk data
and native handles use separately negotiated streams with release and retirement
evidence.

## Local launch approval

Stage the archive with `--stage-extension ARCHIVE`. Request a local review
with `--review-extension-native PACKAGE ARCHIVE_SHA256 REVIEW.json`. The review
includes the chosen platform variant, executable and private file digests, and
the package's requested scopes. After reviewing the executable and its declared
access, pass `--approve-extension-native REVIEW.json EXECUTABLE_SHA256` at local
launch. The profile reopens the exact archive and compares the full review
before it stores approval. Enable or update the reviewed revision separately
through the ordinary extension manager.

An approved native helper runs with the user's operating-system privileges.
Trust covers one exact archive and platform payload. A changed binary or private
file needs a new review. Ordinary extension grants use the existing manager.

## Platform support

| Platform | Ownership design and current availability |
| --- | --- |
| Windows | Golden IO creates children suspended in an owned Job Object. The control launch inherits just the child endpoint of a local duplex pipe. Windows x64 exposes approved native service publishers, events and mapped byte streams. D3D11 texture sharing requires a live renderer on the negotiated hardware adapter. [Job Objects](https://learn.microsoft.com/en-us/windows/win32/procthread/job-objects) · [Process handle inheritance](https://learn.microsoft.com/en-us/windows/win32/procthread/inheritance) |
| Linux | Linux x86_64 exposes native service publishers and events when the host runs in a writable delegated cgroup v2 scope. Golden IO verifies attachment before execution and checks subtree occupancy and root exit before releasing ownership. The private control channel uses a Unix socket pair. [Linux socketpair](https://man7.org/linux/man-pages/man2/socketpair.2.html) · [Linux cgroup v2](https://www.kernel.org/doc/html/latest/admin-guide/cgroup-v2.html#core-interface-files) |
| macOS | Golden IO supervises one process per approved helper under ordinary user credentials. A hard zero process limit closes the unprivileged fork and spawn paths before execution. The independent supervisor owns a private socket lifeline and verifies child exit by reaping it. [Apple resource limits](https://developer.apple.com/library/archive/documentation/System/Conceptual/ManPages_iPhoneOS/man2/setrlimit.2.html) · [XNU process creation](https://github.com/apple-oss-distributions/xnu/blob/main/bsd/kern/kern_fork.c) |

Golden IO creates and connects both Windows endpoints in the owner before launch.
The host verifies both process IDs, keeps its endpoint out of the inheritance
list, and closes its temporary copy of the child endpoint before returning the
suspended process. The child claims the endpoint once and clears inheritance.
The host's overlapped IO uses a single absolute deadline across a frame. When an
operation times out, the adapter cancels it and waits for completion before
releasing the borrowed buffer. [Named pipe creation](https://learn.microsoft.com/en-us/windows/win32/api/namedpipeapi/nf-namedpipeapi-createnamedpipew) · [Overlapped cancellation](https://learn.microsoft.com/en-us/windows/win32/api/ioapiset/nf-ioapiset-cancelioex)

The [Windows fixture](../../crates/golden_extensions/tests/native_owned_transport.rs)
uses the control codec and session on opposite sides of the actual pipe. An
unrelated inheritable event stays private. A stopped reader triggers the write
deadline and a truncated frame is rejected. A live descendant after shutdown
acknowledgment keeps the owned Job Object active until the tree exits.

The Windows x64 manager writes only admitted payloads to a fresh directory
inside the profile. It verifies the staged files again and holds read handles
that exclude writes and deletes through retirement. It starts the absolute
entry in its own directory with a small explicit environment. Helpers are
responsible for their own library loading policy. [Windows file sharing](https://learn.microsoft.com/en-us/windows/win32/api/fileapi/nf-fileapi-createfilew) · [DLL search order](https://learn.microsoft.com/en-us/windows/win32/dlls/dynamic-link-library-search-order)

On Linux x86_64, launch the trusted host inside a delegated scope, for example
`systemd-run --user --scope --property=Delegate=yes /absolute/path/to/host`.
The helper attaches itself to a private child cgroup before the host opens
its execution gate. A separate watchdog owns the group's kill file and uses
the owner's private lifeline to request termination after abrupt owner exit.
The host waits for the root and watchdog to exit and for the kernel to report
the cgroup subtree empty. Cgroup ownership supervises the trusted helper's
processes and leaves its ordinary OS privileges in place. [Systemd delegation](https://wiki.freedesktop.org/Software/systemd/ControlGroupInterface/) · [Linux cgroup v2](https://www.kernel.org/doc/html/latest/admin-guide/cgroup-v2.html#core-interface-files)

The Linux manager stages private files within the profile, verifies them
again, and executes the opened image through its file descriptor. The
[Linux ownership fixture](../../crates/golden_core/runtime/io/tests/linux_owned_process.rs)
exercises a replaced image path, selective descriptor inheritance, socket
deadlines, a detached descendant, and abrupt owner death. [Linux execveat](https://man7.org/linux/man-pages/man2/execveat.2.html)

macOS helpers must run in a single process. They can use threads. Package review
must reject variants that need subprocesses, privilege changes or services that
launch work outside the owner's lifetime. Native approval still trusts helpers
with the user's OS privileges. The process limit applies under ordinary user
credentials. Golden IO refuses elevated hosts and set-ID entries. Before opening
the execution gate, it verifies the hard and soft limits and installs just the
private control endpoint and standard streams. The launch uses a private staged
path and checks the entry's file identity before execution.

The macOS supervisor keeps the original child identity until it reaps that
child. It terminates the child when the host requests retirement or its lifeline
closes. The host requires both the child's terminal status and supervisor exit
before it releases the slot. The [macOS ownership fixture](../../crates/golden_core/runtime/io/tests/macos_owned_process.rs)
checks the process limit, launch gating, descriptor isolation, socket deadlines
and abrupt host death.

The [manager fixture](../../crates/golden_core/engine/tests/extension_native_manager.rs)
uses a verified executable archive through ordinary preparation, publication
and restore. An unpublished candidate's owner starts retirement when the
candidate is abandoned. A crash revokes the generation lease and requires
explicit retry. The process owner retains the staged payloads and its slot
until its entire process tree retires.

A service declaration selects `nativeHelper` execution and supplies schemas
for its methods and events. The manager negotiates the route schema
digests and budgets before publishing that generation. Existing published
service calls check the caller's declared and granted method scope. The native
owner keeps request credit and host quota through terminal wire proof and
retains unsettled quota through owned retirement on disconnect.

The trusted application can subscribe to an event when the publisher has the
declared Event scope. Each event has one local subscriber per publisher
generation. The event stays charged against the host's receive window until
the app takes it or closes the subscription. Revoking the generation closes
its subscriptions and prevents old handles from returning queued events.
This service path handles host-to-helper calls and helper-to-host events.
Helper-initiated service calls, application contribution adapters and native
stream resources require their own admission paths.

The standalone Windows package proofs exercise both native integration paths.
Payload Audit sends checksum events and verifies fresh trust for a changed
binary and retirement after a forced exit under load. Color Surface edits a
GPU-produced image through Win32 controls and verifies texture retirement on
revocation, forced exit, and host shutdown. The platform ownership fixtures
separately exercise descendant retirement and host death.
[Payload Audit](../../crates/golden_core/engine/tests/external/payload-audit/README.md)
· [Color Surface](../../crates/golden_core/engine/tests/external/color-surface/README.md)
