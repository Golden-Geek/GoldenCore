# Golden Extension SDK

`@golden/sdk` supplies author declarations for Golden’s QuickJS extension
runtime. A host exports its contracts with `--export-extension-sdk ./host-sdk`.
Include that directory’s `contracts.d.ts` in the TypeScript project. Include
publisher declarations the same way when the extension depends on their
features or services. Each export also contains a reference and data-only
examples.

```sh
my-host --export-extension-sdk ./host-sdk
```

`defineExtension` declares package metadata and activation together. Bind a
handler by its declared ID during activation. Decision handlers receive a typed
value and return a proposal. The host checks and applies any resulting edits.

Use `schema` constructors when publishing a feature or service. For example,
`schema.document(schema.record([schema.field("value", schema.number())]))`
declares a record with one required numeric field.

The `golden_extension` tool uses the host's archive parser. Its
`publisher-sdk ARCHIVE OUTPUT-DIRECTORY` command exports feature and service
signatures. Supply `--host host-sdk/sdk.json` and repeat `--dependency ARCHIVE`
to check against a selected host and dependency set. The host evaluates
preparation and local approvals.

## Core Wasm guests

Exports for Wasm decisions include `wasm_guest.rs` and a Cargo template.
`REFERENCE.md` lists each generated Rust module. Copy the template as
`Cargo.toml`, put the bindings beside it, and add `guest.rs` with
`mod wasm_guest;`. Implement a function that takes the selected module's
`Input` and returns its `Output`. Generated record fields use a `field_`
prefix. Use `golden_wasm_guest!(crate::wasm_guest::MODULE, your_function)`
to export the decision.

Build the guest with `cargo build --release --target wasm32-unknown-unknown`.
Place the compiled module in the extension project and declare the relative
file in the contribution's `wasm` field with `execution: 'wasm'`. The author
tool includes the file when it packs the project. The host checks the module's
ABI and its imports on preparation.

Use `schema.packedArray('u32', maxItems, minItems)` for a decision endpoint
that exchanges fixed-width numeric elements. The available element types are
`i32`, `u32` and finite `f64`. A packed endpoint has no count header. Its span
length determines the number of little-endian elements. Other Wasm endpoints
use canonical UTF-8 JSON.
