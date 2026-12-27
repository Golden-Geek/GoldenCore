# Golden Extension SDK

`@golden/sdk` supplies author declarations for Golden’s QuickJS extension
runtime. A host exports its contracts with `--export-extension-sdk ./host-sdk`.
Include that directory’s `contracts.d.ts` in the TypeScript project. Include
publisher declarations the same way when the extension depends on their
features or services. Each export also contains a reference and data-only
examples.

JSON service messages can use the full method byte budget up to 256 KiB and
16 levels of nesting. There is no separate default limit on the number of
values. Declare list sizes with `schema.list(item, maxItems, minItems)`.
The method's byte budget still applies to the complete encoded message,
including record keys and delimiters. A host may opt into tighter limits.

```sh
my-host --export-extension-sdk ./host-sdk
```

`defineExtension` declares package metadata and activation together. Bind a
handler by its declared ID during activation. Decision handlers receive a typed
value and return a proposal. The host checks and applies any resulting edits.
Set `description` to plain text explaining what the package does and where to
use it. Manage Extensions shows it alongside the package's declared capabilities.
For a searchable card, add optional `presentation` metadata to `defineExtension`.
Published views also use the package's `presentation.icon` in the workbench.
Set a distinct view `label` and use `category` to place it in the panel picker.
An optional `hostPanel` requests an application-owned panel capability. Follow
the application's authoring guide for supported values.
The card uses a short summary and author name, with the description and package
ID as fallbacks. The manager searches names, IDs, authors, tags, summaries, and
full descriptions together.

```ts
// Fields inside defineExtension({ ... })
description: 'Adjust project levels from a panel that follows your selection.',
presentation: {
  author: 'Studio North',
  summary: 'A project-level controller',
  tags: ['Control', 'Levels'],
  website: 'https://github.com/studio-north/levels',
  icon: 'assets/icon.png',
  screenshots: [{ path: 'assets/editor.webp', caption: 'The level editor' }]
},
assets: ['assets/icon.png', 'assets/editor.webp'],
```

Use plain text for the author (128 UTF-8 bytes), summary and screenshot captions
(240 bytes each), description (2,048 bytes), and up to 12 tags (48 bytes each).
Use an HTTPS project or repository URL without credentials. Include visual
assets in the archive as PNG, JPEG, or WebP. The icon can use up to 48 KiB and
512 pixels per side. Include up to four screenshots, each up to 1 MiB and
2,560 pixels per side. Captions describe the screenshot for screen reader users.
The manager displays the extension glyph when an icon is absent or unreadable.

Each entry in `views` can set `category` to name its submenu in the workbench
tab’s Add Panel menu. The default submenu is **Extensions**. Panels opened
from this menu follow the selection and display a compatible authored item.

An authored field with `definition: { kind: 'curve', canBeDisabled: true, enabled: false }`
creates a native Golden curve that starts disabled. Use `enabled: true` for
a curve that starts active. The Inspector supports adding keys, editing
easing and adjusting the range. Keys are project data and do not change the
schema fingerprint. Curves can also be declared inside collection rows.

For a collection, `initialRows` sets the number of starter items. The
default is `minRows`. For example, `minRows: 0, initialRows: 1, maxRows: 32`
starts with one item and permits removal of the final item. The initial
count must be within the declared bounds. It only affects creation.
Explicitly initialized or saved collections keep their own count.

The host checks schema declarations separately from the space their rows
can occupy. `SchemaLimits.maxAuthoredNodes` defaults to 65,536 nodes per
authored tree, including its root, folders, rows and parameters. Nested
collections count at their maximum sizes even when they start empty.

Set `folderDepth: 2` on a collection with `minRows: 0` to admit up to two
levels of organizational Golden folders. Omit it for a flat collection.
Depth participates in schema identity, nesting checks and the expanded
node budget. Each path segment is a nonempty label up to 128 UTF-8 bytes.
Shared prefixes create one branch. Paths are consumed when building the
tree. Folder nodes remain non-disableable and do not replace item IDs.

A host can initialize `AuthoredFieldValue::Grouped` with folder paths and
typed rows or call `prepare_authored_grouped_append` to reuse or create a
path. An empty path keeps a row at the root. All branches share the same
row maximum. Use `Engine::authored_collection_rows` to read rows in
depth-first order including disabled rows. Apply effective enablement
when rendering. In the UI, descend through regular folders and stop at
item roots. Nested fields inside a row belong to that row.

Set `rowDepth` when rows themselves can be parents. For example, `rowDepth: 2`
allows a root row, its children and their children. Use a value from 1 to 32
with `minRows: 0`. The collection shares one `maxRows` budget across the tree
and omits `folderDepth`. This option participates in schema identity.
Create or move a row under another row using the parent's handle with an
empty field path. The row, its declared fields and its descendants keep their
node IDs when moved. `Engine::authored_collection_rows` visits the tree in
authored order. A collection consumer can read each row's actual Golden parent.

Use `rowCanBeDisabled: true` when switching off a whole item makes sense.
Each item gets Golden's native enabled state and the collection folder
remains organizational. Consumers should check effective enablement.
This option changes the schema fingerprint. Omitting it leaves item
enablement off and preserves the existing schema identity.

A package can mark a trailing optional parameter `compatibleAddition: true`
when adding it to an existing authored collection row. These fields are still
validated and count toward the authored node budget. They leave the base schema
fingerprint intact so persisted collection identities remain valid. A host can
call `prepare_authored_row_additions` to append the missing parameters from the
active declaration, supplying converted values where needed.

The same flag supports parameters in an authored settings root or its usual
folders. Place a new organizational folder of typed parameters after existing
required settings, and mark the folder as optional with `compatibleAddition: true`.
Only ordinary folders and parameters can be part of an added folder. Opening a
project with an active compatible package fills in missing
settings from the declaration defaults. Existing settings keep their values,
addresses and order. The host can also obtain the required edits through
`Engine::prepare_authored_settings_additions`. Collection rows use the
separate row preparation API.

A viewport can record gestures as ordinary authored collection rows. Declare
the stroke tool ID and sample limit in `actions`, then match that ID in the
editor's stroke-delivery tool. Use `append.collection` to name the collection
from the authored target. The path can cross folders. `copy` maps destination
row parameters to source paths on that target. `samples` names a collection
directly inside the new row and maps its typed parameters to `position`
(Vec2), `x`, `y`, or `pressure` (Float). Other parameters keep their schema
defaults. A command with `clear` names an authored collection with a minimum
of zero rows.

```ts
actions: [
  {
    kind: 'stroke', id: 'trace', maxSamples: 32,
    append: {
      collection: ['takes'], label: 'Take',
      copy: { strength: ['pen', 'strength'] },
      samples: { collection: 'points', fields: { xy: 'position', force: 'pressure' } },
    },
  },
  { kind: 'command', id: 'erase', label: 'Clear takes', clear: ['takes'] },
],
```

Scope `command` and `projectWrite` permissions to the view ID. The host checks
the active attachment and grants, validates every sample before attaching the
row, and commits each action as one history step.

For host-sized video compute, `VideoProgram.resolution` names a 16-byte extent
uniform, per-pixel storage buffers, and the compute entries dispatched across
the output. Use 1 × 1 input and output texture placeholders and guard partial
workgroups using the width and height supplied in the uniform.
With `golden.video.compute@1` minor 2, a program can declare `bindings` to
project authored parameters into numbered uniform resources, connect a typed
texture reference, and route transient input from a named viewport pointer
action. Each uniform's `values` are ordered f32 lanes. A `scalar` takes one lane
from a Float, Int or Boolean, an `rgba` takes four lanes from a Color, a `choice`
uses the package's Enum mapping, and a `constant` writes one literal lane.
The host validates resource sizes and reserves the declared extent uniform.

### Static provider catalogs

For a package-published QuickJS or Wasm decision, use the contract's optional
`contribution` schema to describe the static information each provider must
supply in `data`. Without a schema, omit `data` and expect a null descriptor.
Package the provider with the publisher archive as a dependency. Golden checks
the data against that schema when packing and again at admission. Project
references and resource handles cannot appear in these descriptions.

Each description is limited to 16 KiB. Its values count against the package's
combined field budget and all descriptions share the host payload byte limit.
The host rejects duplicate local IDs. Treat labels and other descriptions as
untrusted data, including when quoting them in a prompt.

Inside a service, `features.catalog(key)` reads the approved providers for an
owned or declared decision without invoking any handlers. Entries contain
`contract`, `minor`, `implementation`, `version`, `descriptor`, `childInputs` and `revision`.
The generated publisher types determine the descriptor type. Entries are in
qualified ID order. An absent optional binding returns an empty list. A catalog
may contain up to 1,024 entries and use up to 1 MiB. Check the opaque revision
again before relying on a choice. It conveys no permissions.

### Calling a child decision

A QuickJS provider can declare up to eight named inputs on a published decision.
Each child contract must be published by the provider or listed in its required
features. Declare `children: [{ input: 'scale', contract: 'studio.tint.scale@1' }]`
on the contribution. Use exactly one binding mode for each handler.

```ts
ctx.features.bindComposite('bright', async (value, children) => {
    const handle = children.selected('scale');
    if (handle === null) return value * 2;
    return await children.invoke('scale', handle, value);
});
```

In the calling service, use `features.childOptions(key, implementation, input)`
to show the available descriptors. Use the returned handle for selection even
when labels match. An optional fourth argument lists ancestor selections in
order for deeper inputs. Only the provider needs the child contract's types.
Pass the chosen inputs as `[{ input, handle }]` to the fourth argument of
`features.invokeComposite(key, implementation, value, choices)`, or as
`children` on a preflight route. Each choice can have its own `children`.
Handles expire with the call or generation session. Keep them out of saved
documents and model prompts.

The calling service's picker may receive a stable, opaque `choice` and an
opaque `catalogRevision`. To carry a local selection to a new preflight, resolve
that pair in the current child options and submit the newly scoped handle.
Persist only the stable choice when saving authoring provenance. The stable
choice identifies an implementation but grants no access. The composite
provider's child catalog continues to contain only its scoped choices.

The provider receives only `selected`, `catalog` and `invoke`. An explicit
choice must succeed. In an approved generation the catalog is restricted to
that choice. With no selection, use a documented local baseline. The isolated
author test exercises this baseline. Ordinary synchronous decisions still use
`bind` and can be called without a service.

Nested calls share the remaining deadline. The host allows eight nested calls
in depth, 32 selections per tree and a cumulative 64 decision dispatches and
child catalog reads, 2 MiB of JSON and 65,536 expanded values per service tree
or generation session. Reentering an active worker fails with a route path.

### Host-mediated AI generation

On a host offering structured generation, publish a read-only QuickJS service
and declare it in `usesServices` with methods `prepare` and `finish`. Give both
methods the same local scope. Request `service` and `aiGeneration` permissions
on that scope. Make the latter optional if local edits can work offline.

1. A local action calls the host's `generate_structured` with the active
   package lease, service key, typed input and a host-owned connection.
2. The package's `prepare` handler returns a record containing two strings,
   `instructions` and `input`. Include only the context the user intends to send.
   Optionally declare and return `imageCount` as an integer from 0 to 8. Golden
   checks the exact number of host-approved attachments before calling the
   provider. Return zero for text-only requests. Omitting the field leaves the
   choice to the trusted caller. This count stays local.
3. Golden derives the model's output schema from the input of the selected
   finish method. By default this is `finish`.
   Use a record with required fields, nested records, lists, tagged unions,
   named definitions, enums, strings, UUIDs, numbers, integers and Booleans.
   The host enforces Golden's numeric ranges and collection limits locally.
4. The provider call runs outside the guest worker. The package receives no
   credentials. Golden validates the result before invoking that method, which
   can convert the model's response to a different typed output. The host
   receives that result and token counts. Apply project edits separately.

#### Reviewing a shortlist before generation

For a generation that uses providers, publish and bind a read-only `preflight`
method on the same service and scope. Include it in `usesServices`. Define
its input schema for the local action and its output schema for a record with
two required fields. The `request` field must also satisfy the `prepare` input
schema. The `routes` field is a list of up to 32 records. For each chosen
catalog entry, return a unique local `handle` of at most 32 bytes and copy
its `contract`, `implementation` and `revision`. Keep the short aliases and
approved summaries needed for generation in `request`.

The host calls `preflight_generation` and reviews the local request and
shortlist before calling `generate_approved`. Only send the intended summaries
and aliases to the model. The route table stays local. During preflight the
service can read catalogs. During generation it can call
`await features.invokeApproved(key, handle, input)` for a reviewed route.
Direct provider selection, nested services and live observations are unavailable
in these scoped calls. The same canonical request goes to `prepare` and to
`compose-generation` alongside the validated finish result, including on retry.
Keep no cross-call state in JavaScript globals.

Hosts may hold up to 16 sessions per runtime. A session expires after 15 minutes.
Drop unused sessions to release their slots. A cancellation handle can stop
pending work. The host can inspect `used_routes()` and consume the session
with `apply_generation` for one synchronous project edit. A registry change,
project replacement or changed history invalidates the preview. On
`stale_route`, offer to rebuild the proposal before applying any changes.

To vary the response by action or setting, keep the default `finish` and
declare additional methods named `finish-<variant>` on the same service.
List each one in `usesServices`, publish its input and output schemas,
give it the same scope as `prepare` and bind its handler. Include an optional
`finishMethod` field in the output schema of `prepare`. An enum of the
declared method IDs is a good fit.

For example, a caption tool can return `finishMethod: "finish-title"`
when the user wants only a title. The input of `finish-title` contains
only `title`. Omit the selector or return `"finish"` for a full response
with both `title` and `notes`. Choose the method for every request,
including repairs and reviews. The choice stays local. The selected input
schema governs the provider response, local decoding and validation.
Unknown, undeclared or differently scoped methods fail before transport.
Hosts without selector support reject the extra field in the prepared result.

`prepare` can also declare and return an optional `finishConstraints` list
to narrow choices or collections in the selected input schema. Use up to
16 rules. Each rule has a `path` of 1–12 strings, up to 64 bytes each. A
path names record fields, uses `"[]"` to enter list items, and names a tagged
variant before its field. Paths address inline schema nodes.

- `{ kind: "choices", path: ["operations", "[]"], allow: ["camera"] }`
  keeps the listed enum keys or tagged variants. Supply 1–64 unique declared
  keys from the choices still available at that path. For a bounded string,
  the entries can be local identifiers that fit its declared byte limit.
- `{ kind: "max-items", path: ["outline"], max: 0 }` reduces a list's
  maximum within its declared bounds. A maximum of zero permits only an
  empty list when the list's minimum is zero.

Rules apply in order to the current call. Invalid rules fail before the
provider request. Golden enforces the narrowed schema before invoking the
finish handler, which still receives input under its published contract.
The host keeps the rules local and derives the provider schema from them.
Hosts without constraint support reject prepared results that include the field.

For local conversion that also needs the original input, declare the optional
method `compose-generation` on the same service and scope. Its input schema
must accept a record with `request` (the original action input) and `result`
(the validated output of any selected finish method). Its typed return
value becomes the action output. This extra QuickJS invocation stays local
and has its own byte and time budgets. The model still only receives the
prepared prompt and the selected response schema.

For a host that reviews staged drafts, publish the optional read-only
`inspect-generation` method on the same service and scope as `prepare`.
Declare its input and output schemas and list the method in `usesServices`.
After staging, the host calls `inspect_generation` with local observations.
It validates both schemas and keeps the approved feature routes from
preflight. The observation data stays local. A declared inspection must
succeed before the session can be used to apply the draft. The host decides
whether the returned findings block Apply.

An application that supports another sampling pass can call a declared
`refine-generation` method once before final inspection. Bind it under the
same service and scope. It receives the initial observations. Its result
guides additional local sampling and leaves the draft awaiting inspection.

Dropping the host future cancels the request. Revoking approval or replacing
the project invalidates pending work. A declined or truncated response never
reaches the selected finish method.

The desktop workbench entry point is `generateFromExtension(session, action, signal)`
from `golden_ui`. Supply the active extension as `owner`, its own service key as
`service`, and the selected `input`. Invoke it from a user action. The service
has no ambient ability to start requests. For optional visual review, tell the
user which frames will be shared and supply only approved host-rendered frames
in `reviewImages`. Each entry is raw base64 JPEG data, at most 512 KiB decoded
and 1024 pixels per side. Omit the field for text-only generation. An action
can include at most eight frames and must never capture the workbench itself.

On Windows, choose a provider under **Preferences → AI Providers**. LM Studio
uses the local server on port 1234 by default. Refresh the list after installing
a model. Only language models appear, and the picker indicates vision support
and load state. **Skip Reasoning** is off by default. Turn it on to request
shorter responses from local models that support disabling reasoning. This
can save tokens at the cost of accuracy. Other models keep their own defaults.
No cloud provider is used as a fallback. For ChatGPT, expand
the account folder, choose **Continue with ChatGPT**, finish in the system
browser, and select an available model. Use **Manage usage** to review plan
limits. The optional OpenAI API and Claude API connections use separate keys.
Account tokens and API keys stay outside projects and preferences files.
Applications using the desktop host must allow `lm_studio_models`, `ai_credentials`,
`chatgpt_account`, `generate_ai` and `cancel_ai` for their trusted main window.

### Reviewing a local service action

A local action can use the same `preflight` response and provider handles.
Declare the action and optional inspection as read-only QuickJS methods with
the same scope as `preflight`. Include all three methods that you use in
`usesServices`. The `request` returned by `preflight` must match the action's
input schema. The methods run with the approved service scope.

A host calls `preflight_reviewed_service` with the declared method IDs, then
`run_reviewed_service` with the returned session. The action can call
`features.invokeApproved` for any selected handle. If the host selected an
inspection method, it stages the action result and passes only the approved
observations to `inspect_reviewed_service`. It can then pass the completed
session to `apply_authored_edits`. Golden rechecks the exact routes and project
history before Apply. An inspection must complete before the session can commit.

Service handlers can use `context.data?.fingerprint(text)` to identify generated
data across sessions. It returns the SHA-256 digest of up to 256 KiB of UTF-8
text as lowercase hexadecimal. For structured data, choose a stable text
representation before calling it. Continue to verify the current reviewed
provider route when invoking a provider. The fingerprint identifies data, and a
reviewed handle authorizes the call.

Use `await context.data?.checkpoint?.()` between bounded batches of local
service work. It suspends JavaScript for the host to check the request before
resuming. Each checkpoint consumes a service call and resumes under the same
end-to-end deadline, cancellation, and request quotas.

### Baking generated JavaScript

Service handlers can use `await context.scripts.bake(source, input)` to turn a
short JavaScript function body into JSON. Keep the executable text out of the
package VM. Pass only the data that the function needs. In older hosts, check
for `context.scripts` before offering the option.

```ts
ctx.services.bind('sample', async ({ body, times }, { scripts }) => {
    // Example body for a smooth ramp
    // return input.map(t => t * t * (3 - 2 * t))
    const values = await scripts.bake(body, times)
    if (!Array.isArray(values) || values.length !== times.length ||
        !values.every(v => Number.isFinite(v) && v >= 0 && v <= 1)) {
        throw new Error('Expected one normalized sample per time')
    }
    return values
})
```

The body runs synchronously in strict mode with one argument named `input`.
Each pass uses a fresh QuickJS runtime without package globals, project
handles, resource brokers, module loading, a clock or `Math.random`. Include
a seed in the input if the algorithm needs variation. Golden compares the
encoded result of two passes byte for byte before returning a detached copy.
This checks repeatability on the current host. Use a package validator for
units, bounds, identifiers and relationships before proposing edits.

| Limit | Budget |
| --- | --- |
| Calls | One per service invocation |
| Source | 16 KiB UTF-8 |
| Input and output | 64 KiB JSON each |
| Output | 16,384 values, 32 levels below the root |
| Per pass | 8 MiB QuickJS heap, 512 KiB stack, 50 ms including setup |

The enclosing service deadline and cancellation still apply. The package
worker waits while each pass runs. Return plain JSON objects, dense arrays
or finite JSON scalars. The encoder rejects accessors, cycles, promises and
lossy values such as `NaN`. A rejection provides a `code` and a short
`message`. Codes are `input`, `limit`, `runtime`, `script`, `timeout`, `output`
and `unstable`. A script error can include one-based `line` and `column`.
Return diagnostics through the package's declared result schema when a
caller needs to offer a repair. Persist validated values for later use.

### Declaring package dependencies

Use a package dependency for a publisher and identify its feature in `requires`.
The publisher's ID must match a required dependency and own the feature namespace.
An ownerless requirement refers to a host capability. The manager never looks up
a package to provide it.

```ts
dependencies: [{
  id: 'studio.palette', range: '^1.2.0',
  source: { kind: 'git', url: 'https://code.example.org/studio/palette' }
}],
requires: [{ owner: 'studio.palette', id: 'studio.palette.mix', major: 1 }]
```

Omitting `source` selects `{ kind: 'official' }`, the application's official
list. Use an HTTPS Git repository URL for an external source. Leave out
credentials, query strings and fragments. The packer normalizes a trailing
`.git` and preserves case-sensitive paths outside GitHub. Set `optional: true`
only for an optional dependency. Each package ID has one source declaration.

Packing is offline. Pass the selected publisher archive using `--dependency`
to supply the declarations and check the version. A source declaration does
not approve downloads, grant permissions or change a user's local source pins.

### Distributing prebuilt releases

On GitHub, publish a release named by the manifest's SemVer tag (an initial
`v` is optional) with one uploaded `.golden-extension` asset. Latest installs
skip drafts and prereleases. The desktop manager checks the tag, size and
any GitHub SHA-256 digest against the downloaded archive.

On other public HTTPS Git servers, create a dedicated branch named
`golden-releases-v1`. Commit `index.json` and the prebuilt archives together
at the root of that branch. The client reads
`<repository>/-/raw/golden-releases-v1/index.json` and sibling files with
HTTPS GET. Configure a read-only mapping to that branch if the server uses
a different raw-file route. The client never invokes Git or build scripts.

For example, replace the size and SHA-256 below with the exact archive byte
count and lowercase hexadecimal digest. Copy the ordered dependencies from
the packed manifest, including optional edges and source declarations.

```json
{
  "format": "golden.releases/1",
  "package": "studio.palette",
  "releases": [{
    "version": "1.2.0",
    "file": "palette-1.2.0.golden-extension",
    "size": 1536,
    "sha256": "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
    "dependencies": []
  }]
}
```

Use one entry per version and immutable, versioned filenames. Keep each
archive name within 128 ASCII letters, digits, dots, underscores and hyphens.
Avoid a leading dot. Paths, credentials, cross-origin redirects and private
network destinations are rejected. Direct Git sources identify an external,
unverified publisher. Only a trusted product index can attest to publisher
identity.

### Publishing and using services

Use `schema` constructors when publishing a feature or service. For example,
`schema.document(schema.record([schema.field("value", schema.number())]))`
declares a record with one required numeric field.

Inside a service method, await `features.invoke(key, input)` to call the
default implementation of an owned or declared package decision. Include the
publisher's exported TypeScript declarations to type the input and result.
Pass a qualified implementation ID as the third argument to call that exact
route. The promise rejects with a diagnostic when the route is unavailable,
the data fails validation, or the call would reenter one of its active workers.
The service deadline also bounds the call. Decisions with project modifiers
require a project-scoped caller. The isolated author runner exercises individual
handlers. Use a host that supports published decision calls to test composition.

Use `events.subscribe(scope, targetUuid, ['value'])` inside a service method
to observe committed project changes. Request the host's scope with
`projectRead` and `projectObserve` permissions in the package. The scope
defines the available target type and fields. The host checks approval and
the current target before capturing its typed values in `subscription.snapshot`.

Keep the subscription in the worker and call `await subscription.poll()`
from a later service method. Continue polling while the reply's `hasMore`
is true. If a poll rejects with `revision_conflict`, call
`await subscription.resnapshot()` before polling again. It recaptures the
same target and fields with a fresh replay boundary. Reopen after a target
is reattached or a project is replaced. Call `subscription.dispose()` to
release the cursor. A package can retain up to 16 subscriptions per
generation and each cursor allows one read at a time.

Declare a project command in `commands` to expose a pure decision on one
of the package’s `authoredTypes`. Set `target` to the qualified authored
type and `contract` to a structured decision the package publishes. Bind
its default provider with `ctx.features.bind`. The two record schemas must
name the direct fields in `read` and `write`. They exchange tagged Golden
parameter values, such as `{ Float: 3 }`. Optional output fields allow a
proposal to leave those parameters alone.

Approve `command` and `projectWrite` at the command’s local ID. Commands
that capture values also require `projectRead` at that ID. Golden displays
the command in its declared `placements` and validates the whole proposal
before accepting its history step. For observations on an owned authored
item, approve `projectRead` and `projectObserve` at the local authored
type ID and pass that ID as the subscription scope.

Use `usesCommands` to name a qualified command and the local `command`
permission that grants access to it. Declare the publishing package as a
dependency for a foreign command. An optional dependency produces an
unavailable route while its publisher is absent. Register
`ctx.commands.onAvailability` during activation to receive the status
of each declared route and changes to its publishing generation.

An effectful service declares `effect: 'projectCommand'`. A trusted local
host starts it with `start_published_service_with_project_command` and
selects one command and target UUID. Inside that call,
`await commands.invoke(id, targetUuid)` dispatches the selection through
Golden’s project command transaction. The receipt contains the command,
originating package, project generation, implementation, and typed output.
The host rejects calls outside the selection, calls that reenter an active
worker, and a second invocation in the same service turn. Cancellation
before commit drops the proposal.

The `golden_extension` tool uses the host's archive parser. Its
`publisher-sdk ARCHIVE OUTPUT-DIRECTORY` command exports feature and service
signatures. Supply `--host host-sdk/sdk.json` and repeat `--dependency ARCHIVE`
to check against a selected host and dependency set before exporting. A
blocking compatibility error leaves the destination untouched. The host
evaluates preparation and local approvals. The [decision chain starters](https://github.com/Golden-Geek/GoldenCore/tree/main/packages/golden-extension-tool#build-a-decision-chain)
show how to package a publisher, a composite provider with its own extension
point, a leaf provider and an independent service consumer.

### Isolated text view actions

When an application contribution declares an action for a text view, its
module can export a named `action` function alongside the default renderer.
Type it as `ExtensionViewAction<Input, Output>` and use the application's
documented input and output types. The workbench calls it with an action ID
and a JSON input after the initial render. Return a JSON value within 262144
UTF-16 code units and 1500 ms. Rendering and actions run serially in the
same isolated worker.

The application selects the attached editor, checks `projectRead`,
`command`, and `projectWrite` grants at its local view ID, and validates
the result before acting on it. The module receives only the data supplied
by the application. Returning a result does not write to the project.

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
