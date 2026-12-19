# Golden Core

- Keep crates and UI packages usable by both products through public APIs. App-specific nodes, policies, and UI belong in the application repositories.
- Keep every extension's implementation, data, and editor in the package, including first-party packages and tests. Expose reusable SDK capabilities for isolated packages. Never add native or workbench logic for a specific package identity, authored schema, shader layout, or tool. Qualify new capabilities with independent packages against one unchanged host build.
- Use the public [extension presentation fields](packages/golden-sdk/README.md) for catalog text, tags, links, icons, and screenshots. Keep preview images in the package and use the workbench's filled extension glyph when the package has no displayable icon.
- In every Golden app, container enablement is opt-in. Leave folders and settings groups that only organize their contents non-disableable. Set `can_be_disabled = true` only when turning the container and its contents off is meaningful. Use its built-in `enabled` state, with no duplicate Boolean. When migrating a genuine container toggle, move its existing state and consumers to the node. See [application contracts](docs/architecture/application-contracts.md).
- Keep Rust DTOs and generated TypeScript in one change. Run `npm run codegen` after changing a shared contract and check that a second generation leaves the checkout clean.
- Validate the touched Rust and UI layers together. Use `cargo fmt --all`, locked Cargo checks and tests, and the affected npm workspace checks. Run native hardware tests only after the relevant software checks pass.
- Keep runtime and tests separate. Place Rust unit-test modules and fixtures under `tests/` directories. Keep generated output and vendor notices with their owners.
- Stay on `main` unless the work needs a separate branch. When branch work is done, merge it into `main` and delete the temporary branch locally and remotely. Keep downstream submodule pins fetchable.
- The pinned toolchain and platform libraries are documented in [the README](README.md) and [CI](.github/workflows/ci.yml).
