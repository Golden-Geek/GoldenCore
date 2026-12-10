# Golden Core

Golden Core is the shared Rust runtime and Svelte workbench for [Chataigne2](https://github.com/Golden-Geek/Chataigne2) and [MapGyver2](https://github.com/Golden-Geek/MapGyver2). Applications pin this repository as a Git submodule at `golden/`.

- `crates/golden_core` contains the public application API, engine, persistence, protocol and hosts. See [application contracts](docs/architecture/application-contracts.md) and [host boundaries](docs/architecture/hosts.md).
- `crates/` also owns the reusable graph, asset, audio, video and timing primitives.
- `packages/` contains the generic workbench, graph canvas, audio controls and video preview.
- `vendor/` contains patched dependencies. Consumer Cargo roots apply the required patches from the same submodule revision.

Use the Rust version in `tools/bootstrap/rust-version` and the Node version in `.nvmrc`. See the CI workflow and each crate's documentation for platform libraries and SDKs. From the repository root:

```sh
npm ci
npm run check
npm test
cargo test --locked --workspace -- --test-threads=1
```

Run `npm run codegen` when shared Rust DTOs change. Commit the generated TypeScript with its Rust source. See [the wire contracts](docs/architecture/ui-protocol.md).

## MCP server

Install the stdio server with `npm ci --prefix tools/mcp`. In your MCP client, set the server command to `node` and pass the absolute path to `tools/mcp/server.mjs` as its sole argument. Start a Golden application and set `GOLDEN_HOST_URL` in the MCP server environment to the application's UI origin (default `http://127.0.0.1:7010`).

Use `golden_list_nodes` to find runtime node IDs and `golden_get_node` to inspect a parameter's typed value. Pass that value shape to `golden_set_parameter`. Edits participate in the active project's undo and redo history. Refresh node IDs after switching projects. A product can import `serve` and supply its default port and a `register({ tool, host, z })` callback to add tools to the same server.

This source was extracted from Chataigne2 commit `3b7a4bbcbfc211903a52d43f31d3fe5e17e73ac3`. See the [repository license](LICENSE), [retained Golden Core notice](licenses/golden-core-AGPL-3.0.txt), and notices alongside vendored sources.
