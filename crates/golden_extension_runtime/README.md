# Golden extension CPU operations

The host submits an operation by qualified ID and supplies input bytes and a project revision
guard. The worker compiles the package's module on demand and shares compiled code between
calls. Every invocation creates a separate guest instance. The caller interprets returned bytes
and uses normal host edit APIs to author changes. Check the reply's project guard again at the
edit boundary.

## Standard app host

The `golden_core/extension-operations` Cargo feature enables operation dispatch in
Golden desktop and headless hosts. Packages using this API declare
`"golden.extensions.operations": 1` in their manifest's `requires`.

An authoring session posts a `UiExtensionOperationRequest` to
`/api/ui/extension-operation` with the project generation, qualified operation ID,
and JSON input. The host replies with the captured generation and the guest's
decoded JSON value. Native code can submit the same request to
`ProductionRuntime::start_extension_operation` and await the ticket off the control
actor. A project change retires outstanding results. Apply authored changes with
the normal Golden edit APIs in the originating generation.

Scripts can call the same installed operations through the standard app operation callbacks.

```js
gc.invokeAppOperation('next-count', 'golden.extensions', 'invoke', {
    operation: 'example.operations:increment',
    input: 41
});

function onAppOperationResult(reply) {
    if (reply.request_id === 'next-count' && reply.status === 'applied') {
        local.getChild('count').value = reply.value;
    }
}
```

Golden queues the guest after the initiating script callback's edits commit. The result is
delivered to the same script instance on a later engine turn. Reloading the script or
replacing its project retires that delivery.

## WebAssembly ABI

Use a core WebAssembly module with 32-bit memory. Export the following items:

| Export | Signature | Purpose |
| --- | --- | --- |
| `memory` | Linear memory | Contains input and output buffers |
| `golden_alloc` | `(i32 length) -> i32` | Reserves the input buffer and returns its byte offset |
| Operation entry named in the manifest | `(i32 offset, i32 length) -> i64` | Returns the output offset in the high 32 bits and its byte length in the low 32 bits |

The input and output payload format belongs to the calling API. Buffers live for one invocation.
Golden copies the output and retires the guest instance after the call. A guest trap fails the
current request. Imports are rejected, so modules can only read the supplied data and their own
memory.

Each call can transfer up to 1 MiB in each direction and use up to 16 MiB of linear memory.
Wasmtime's instruction budget covers guest initialization, allocation and the operation itself.
Each module can contain up to 2 MiB of WebAssembly. The worker caches up to eight compiled
modules, each with a compiled image of up to 8 MiB. The host queue bounds pending calls and
replies by both item count and retained bytes.
[Rust starter](examples/operation-starter)
