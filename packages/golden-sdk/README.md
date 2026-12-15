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
