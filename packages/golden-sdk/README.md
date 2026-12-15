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

The Golden archive backend shares the host's package checks. Its
`publisher-sdk ARCHIVE OUTPUT-DIRECTORY` command exports published feature and
service signatures. Its `inspect` and `validate` commands read an archive
without running it. Supply `--host host-sdk/sdk.json` and repeat
`--dependency ARCHIVE` to check compatibility against a selected host and
dependency set. Preparation and local approvals are evaluated by the host.
