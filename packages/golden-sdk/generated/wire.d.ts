// Generated from Golden Extensions wire types. Do not edit manually.
export declare const SDK_ABI: 1;
export type ArchiveLimits = { maxFiles: number, maxPayloadBytes: number, maxManifestBytes: number, maxArchiveBytes: number, };
export type AuthoredDefinition = { "kind": "parameter", default: ParamValue, constraints: ParameterConstraints, } | { "kind": "curve", canBeDisabled: boolean, enabled: boolean, } | { "kind": "folder", canBeDisabled: boolean, fields: Array<AuthoredField>, } | { "kind": "collection", minRows: number, maxRows: number,
/**
 * New collections start at this count, independently of the deletion floor.
 */
initialRows?: number,
/**
 * Each item uses the standard enabled state when opted in.
 */
rowCanBeDisabled?: boolean,
/**
 * Allow rows under this many organizational folders, sharing one collection budget.
 */
folderDepth?: number,
/**
 * Allow authored rows to parent other rows from this collection.
 */
rowDepth?: number, fields: Array<AuthoredField>, };
export type AuthoredField = { id: LocalId, label: string, help: string, required: boolean,
/**
 * An optional parameter or organizational parameter folder for previously saved instances.
 */
compatibleAddition?: boolean, definition: AuthoredDefinition, };
export type AuthoredType = { id: QualifiedId, schema: number, label: string, help: string, fields: Array<AuthoredField>, };
export type Cardinality = "single" | "multiple";
export type ChildChoice = { input: LocalId, handle: ContentDigest, children?: Array<ChildChoice>, };
export type ChildDecision = { input: LocalId, contract: ContractKey, };
export type ChildOption = { handle: ContentDigest,
/**
 * Opaque identity for selecting the same implementation in a later catalog.
 */
choice?: ContentDigest,
/**
 * Opaque catalog revision for a selection being reviewed locally.
 */
catalogRevision?: ContentDigest, version: PackageVersion, childInputs: Array<LocalId>, descriptor: unknown, };
export type CommandAvailability = { id: QualifiedId, status: ServiceAvailabilityStatus, };
export type CommandPlacement = "menu" | "toolbar" | "nodeContext";
export type ContentDigest = string;
export type ContractAvailability = { "kind": "available" } | { "kind": "unavailable", reason: string, };
export type ContractDescriptor = { owner: Namespace, key: ContractKey, minor: number, documentation: string, input: SchemaDocument, output: SchemaDocument, contribution: SchemaDocument | null, participation: Array<Participation>, cardinality: Cardinality, selection: SelectionScope, classes: Array<ExecutionClass>, budget: FeatureBudget, permissions: Array<PermissionNeed>, defaultImplementation: QualifiedId | null, fallback: FallbackPolicy, preparation: PreparationPolicy, retirement: RetirementPolicy, };
export type ContractId = string;
export type ContractKey = string;
export type Contribution = { id: LocalId, contract: ContractId, major: number, kind: Participation,
/**
 * Nonempty only for asynchronous composite providers.
 */
children?: Array<ChildDecision>, stage?: ModifierStage, before?: Array<ModifierReference>, after?: Array<ModifierReference>, handler: LocalId | null, execution: ExecutionClass | null, variant: LocalId | null,
/**
 * Portable core module using the Golden Wasm guest ABI.
 */
wasm?: PackagePath, gatedBy: FeatureReference | null, permissions: Array<PermissionScope>, data: JsonValue | null, };
export type CssUnit = "px" | "rem" | "em" | "percent" | "vw" | "vh";
export type CssValue = {
/**
 * Numeric component.
 */
value: number,
/**
 * CSS unit.
 */
unit: CssUnit, };
export type Diagnostic = { phase: DiagnosticPhase, code: DiagnosticCode, owner: Namespace | null, package: PackageId | null, declaration: string | null, requestId: WireCounter | null, retryable: boolean, message: string, details: DiagnosticDetails, };
export type DiagnosticCode = "invalid_package" | "invalid_contract" | "invalid_payload" | "dependency_missing" | "cycle" | "conflict" | "unsupported" | "permission_denied" | "unavailable" | "busy" | "stale_project" | "stale_generation" | "stale_route" | "stale_target" | "revision_conflict" | "rejected" | "cancelled" | "timeout" | "guest_fault" | "deferred";
export type DiagnosticDetails = {
/**
 * JSON Pointer to the obstructed declaration or value. Empty denotes the root.
 */
path: string, dependencyChain: Array<PackageId>, expected: string | null, actual: string | null, source: SourceLocation | null, recovery: string | null, affectedChoices: Array<ImplementationKey>, };
export type DiagnosticPhase = "inspect" | "resolve" | "prepare" | "publish" | "invoke" | "retire";
export type ExecutionClass = "rust" | "quickJs" | "wasm" | "video" | "audio" | "timeline" | "graph" | "nativeHelper";
export type ExtensionViewDeclaration = { id: LocalId, label: string,
/**
 * Optional submenu in the workbench panel picker. Defaults to Extensions.
 */
category?: string,
/**
 * Optional application-owned panel capability used to open this view.
 */
hostPanel?: QualifiedId, target: QualifiedId, module: PackagePath, surface?: ExtensionViewSurface, fields?: Array<LocalId>, edits?: Array<ExtensionViewportEdit>, actions?: Array<ExtensionViewportAction>, };
export type ExtensionViewSurface = "text" | "viewport";
export type ExtensionViewportAction = { "kind": "stroke", id: LocalId, maxSamples: number, append?: ExtensionViewportAppend, } | { "kind": "command", id: LocalId, label: string, clear?: Array<LocalId>, } | { "kind": "pointer", id: LocalId, };
export type ExtensionViewportAppend = {
/**
 * Path from the target through folders to the ordered collection.
 */
collection: Array<LocalId>, label: string,
/**
 * Row parameter ID to parameter path from the target, through folders only.
 */
copy?: { [key in LocalId]: Array<LocalId> }, samples: ExtensionViewportSampleFields, };
export type ExtensionViewportAxis = "x" | "y";
export type ExtensionViewportBounds = { x: number, y: number, width: number, height: number, };
export type ExtensionViewportDelivery = "latest" | "stroke";
export type ExtensionViewportEdit = { tool: LocalId, field: LocalId, axis: ExtensionViewportAxis, min: number, max: number, };
export type ExtensionViewportFrame = { text: string, aspect: number, overlays: Array<ExtensionViewportOverlay>, tools: Array<ExtensionViewportTool>, defaultTool: LocalId | null, };
export type ExtensionViewportInput = { gesture: number, tool: LocalId, phase: ExtensionViewportPhase, x: number, y: number,
/**
 * Normalized pointer force from the workbench, when supplied by the host.
 */
pressure?: number, };
export type ExtensionViewportOverlay = { bounds: ExtensionViewportBounds, tone: ExtensionViewportTone, };
export type ExtensionViewportPhase = "begin" | "move" | "end" | "cancel";
export type ExtensionViewportSampleFields = { collection: LocalId, fields: { [key in LocalId]: ExtensionViewportSampleValue }, };
export type ExtensionViewportSampleValue = "position" | "x" | "y" | "pressure";
export type ExtensionViewportTone = "accent" | "muted" | "warning";
export type ExtensionViewportTool = { id: LocalId, label: string, hit: ExtensionViewportBounds, delivery: ExtensionViewportDelivery, };
export type FallbackPolicy = "rejectInvocation" | "useBuiltIn";
export type FeatureBudget = { maxInputBytes: number, maxOutputBytes: number, timeoutMs: number, };
export type FeatureReference = { id: ContractId, major: number, };
export type FeatureRequirement = { id: ContractId, major: number, minMinor: number, owner: PackageId | null, };
export type Field = { name: string, required: boolean, schema: Schema, };
export type FileConstraints = {
/**
 * Optional extension groups accepted by this file parameter.
 *
 * Empty means all groups are accepted.
 */
allowed_types?: Array<FileTypeGroup>,
/**
 * Optional explicit extension allow-list (`wav`, `.mp3`, ...).
 *
 * Empty means all extensions are accepted.
 */
allowed_extensions?: Array<string>, };
export type FileTypeGroup = "audio" | "video" | "script";
export type GitRepository = string;
export type GuestCommandReceipt = { command: QualifiedId, origin: PackageId, projectGeneration: WireCounter, implementation: QualifiedId, output: { [key in LocalId]: ParamValue }, };
export type HostContract = { descriptor: ContractDescriptor, availability: ContractAvailability, };
export type HostDescription = { sdkAbi: number, id: Namespace, build: string, classes: Array<ExecutionClass>, platform: HostPlatform | null, limits: SchemaLimits, archiveLimits: ArchiveLimits, contracts: Array<HostContract>, };
export type HostPlatform = { os: LocalId, arch: LocalId, };
export type ImplementationKey = { contract: ContractKey, implementation: QualifiedId, };
export type JsonValue = number | string | boolean | Array<JsonValue> | { [key in string]: JsonValue } | null;
export type LocalId = string;
export type ModifierReference = { implementation: QualifiedId, optional: boolean, };
export type ModifierStage = "input" | "output";
export type NamedSchema = { id: LocalId, schema: Schema, };
export type Namespace = string;
export type NativeAccept = { protocol: NativeVersion, identity: NativeIdentity, features: Array<LocalId>, routes: Array<NativeRoute>, maxFrameBytes: number, toHostCredit: NativeCredit, toHelperCredit: NativeCredit, };
export type NativeCredit = { frames: number, bytes: number, };
export type NativeD3d11Stream = { adapterLow: number, adapterHigh: number, width: number, height: number, };
export type NativeDirection = "hostToHelper" | "helperToHost";
export type NativeFeature = { id: LocalId, required: boolean, };
export type NativeHello = { protocol: NativeVersionRange, features: Array<NativeFeature>, routes: Array<NativeRoute>, maxFrameBytes: number, receiveCredit: NativeCredit, };
export type NativeHelperFrame = { "kind": "hello", offer: NativeHello, } | { "kind": "message", message: NativeMessage, };
export type NativeHostFrame = { "kind": "accept", session: NativeAccept, } | { "kind": "message", message: NativeMessage, };
export type NativeIdentity = { package: PackageId, archiveDigest: ContentDigest, variant: LocalId, generation: WireCounter, };
export type NativeMessage = { "kind": "request", requestId: WireCounter, route: NativeRouteKey, remainingMs: number, replyBytes: number, input: JsonValue, } | { "kind": "response", requestId: WireCounter, outcome: NativeOutcome, } | { "kind": "event", route: NativeRouteKey, payload: JsonValue, } | { "kind": "cancel", requestId: WireCounter, } | { "kind": "credit", returned: NativeCredit, } | { "kind": "heartbeat", sequence: WireCounter, reply: boolean, } | { "kind": "streamOpen", requestId: WireCounter, transport: LocalId, descriptor: JsonValue, } | { "kind": "streamClose", streamId: WireCounter, } | { "kind": "sharedStream", signal: NativeStreamSignal, } | { "kind": "error", code: DiagnosticCode, message: string, } | { "kind": "shutdown", } | { "kind": "shutdownAck", };
export type NativeOutcome = { "kind": "ok", output: JsonValue, } | { "kind": "failed", code: DiagnosticCode, message: string, } | { "kind": "cancelled", };
export type NativeRoute = { key: NativeRouteKey,
/**
 * SHA-256 of the canonical declared input and output schemas.
 */
schemaDigest: ContentDigest, };
export type NativeRouteKey = { contract: ContractKey, member: LocalId, kind: NativeRouteKind, direction: NativeDirection, };
export type NativeRouteKind = "service" | "event";
export type NativeServiceEvent = { id: LocalId, scope: LocalId, payload: SchemaDocument, maxBytes: number, };
export type NativeStreamFrame = { slot: number, sequence: WireCounter, bytes: number, };
export type NativeStreamLayout = {
/**
 * Application format agreed by the host and helper when opening the stream.
 */
format: LocalId, slots: number, slotBytes: number, overflow: NativeStreamOverflow, };
export type NativeStreamOffer = {
/**
 * Increasing session-local key for the adjacent platform transfer record.
 */
mappingKey: WireCounter,
/**
 * Package permission scope and producer selector chosen by the trusted host.
 */
scope: LocalId, layout: NativeStreamLayout,
/**
 * Omitted for byte mappings. Requires the independently negotiated D3D11 feature.
 */
d3d11?: NativeD3d11Stream, };
export type NativeStreamOverflow = "backpressure" | "dropNewest";
export type NativeStreamSignal = { "kind": "open", streamId: WireCounter, offer: NativeStreamOffer, } | { "kind": "opened", streamId: WireCounter, accepted: boolean, } | { "kind": "ready", streamId: WireCounter, frame: NativeStreamFrame, } | { "kind": "release", streamId: WireCounter, slot: number, sequence: WireCounter, } | { "kind": "close", streamId: WireCounter, } | { "kind": "closed", streamId: WireCounter, };
export type NativeVersion = { major: number, minor: number, };
export type NativeVersionRange = { major: number, minMinor: number, maxMinor: number, };
export type NodeReference = {
/**
 * Persistent target identity.
 */
uuid: NodeUuid,
/**
 * Optional projection applied when resolving source value from this target.
 */
projection?: ParamValueProjection | null,
/**
 * Cached user-facing target name used when the reference is currently unresolved.
 */
cached_name?: string | null,
/**
 * Optional relative path from the resolved root to this target.
 *
 * Each segment is a child `decl_id` under the previous segment.
 */
relative_path_from_root?: Array<string>, };
export type NodeUuid = string;
export type PackageCommandRequirement = {
/**
 * Command ID, including its publishing package.
 */
id: QualifiedId,
/**
 * Local Command grant that permits use of this route.
 */
scope: LocalId, };
export type PackageDependency = { id: PackageId, range: VersionRange, optional: boolean, source: PackageSource, };
export type PackageFile = { path: PackagePath, bytes: number, sha256: ContentDigest, };
export type PackageFormat = "golden.package/1";
export type PackageId = string;
export type PackageItemCommand = {
/**
 * Stable local command ID and permission scope.
 */
id: LocalId,
/**
 * Workbench and history label.
 */
label: string,
/**
 * A pure, data-only decision published by the command's package.
 */
contract: ContractKey,
/**
 * Exact authored item type owned by the package.
 */
target: QualifiedId,
/**
 * Direct parameters projected into the decision as tagged Golden values.
 */
read: Array<LocalId>,
/**
 * Direct parameters to which the decision can propose exact values.
 */
write: Array<LocalId>,
/**
 * Workbench surfaces that expose the command.
 */
placements: Array<CommandPlacement>, };
export type PackageManifest = { format: PackageFormat, sdkAbi: number, id: PackageId, name: string,
/**
 * Plain-text description displayed when reviewing an installed revision.
 */
description?: string, presentation?: PackagePresentation, version: PackageVersion, requires: Array<FeatureRequirement>, optional: Array<FeatureRequirement>, dependencies: Array<PackageDependency>, permissions: Array<PermissionNeed>, publishes: Array<ContractDescriptor>, publishesServices?: Array<ServiceDescriptor>, usesServices?: Array<ServiceRequirement>, authoredTypes: Array<AuthoredType>, views?: Array<ExtensionViewDeclaration>,
/**
 * Public project commands on the package's own authored items.
 */
commands?: Array<PackageItemCommand>,
/**
 * Exact commands this package can discover or invoke with local approval.
 */
usesCommands?: Array<PackageCommandRequirement>, contributes: Array<Contribution>, behavior: PackagePath | null, variants: Array<PlatformVariant>, files: Array<PackageFile>, };
export type PackagePath = string;
export type PackagePresentation = { author?: string, summary?: string, tags?: Array<string>, website?: string, icon?: PackagePath, screenshots?: Array<PackageScreenshot>, };
export type PackageScreenshot = { path: PackagePath, caption: string, };
export type PackageSource = { "kind": "official", } | { "kind": "git", url: GitRepository, };
export type PackageVersion = string;
export type PackedScalar = "i32" | "u32" | "f64";
export type ParamValue = { "Trigger": never[] } | { "Int": number } | { "Float": number } | { "Str": string } | { "Bytes": Array<number> } | { "File": string } | { "Enum": string } | { "Bool": boolean } | { "CssValue": CssValue } | { "Vec2": [number, number] } | { "Vec3": [number, number, number] } | { "Color": [number, number, number, number] } | { "Reference": NodeReference };
export type ParamValueProjection = "floatToVec2X0" | "floatToVec20Y" | "floatToVec2XX" | "floatToVec3X00" | "floatToVec30Y0" | "floatToVec300Z" | "floatToVec3XXX" | "vec2X" | "vec2Y" | "vec2ToVec3XY0" | "vec2ToVec3X0Y" | "vec2ToColorHs" | "vec3X" | "vec3Y" | "vec3Z" | "vec3ToVec2XY" | "vec3ToVec2XZ" | "vec3ToVec2YZ" | "vec3ToColorRgb" | "vec3ToColorHsv" | "colorR" | "colorG" | "colorB" | "colorA" | "colorToVec3Rgb" | "colorToVec3Hsv" | "colorToVec2Hs";
export type ParameterConstraintPolicy = "ClampAdapt" | "Reject";
export type ParameterConstraints = {
/**
 * Optional numeric range constraints.
 */
range?: RangeConstraint | null,
/**
 * Optional numeric step increment.
 *
 * Applies to scalar numeric values and each component of vector values.
 */
step?: number | null,
/**
 * Optional base used for step snapping/validation.
 *
 * Applies to scalar numeric values and each component of vector values.
 */
step_base?: number | null,
/**
 * Optional enum-domain constraints.
 */
enum_options?: Array<ParameterEnumOption>,
/**
 * An absent policy keeps the ordinary closed enum domain.
 */
enum_domain?: ParameterEnumDomainPolicy | null,
/**
 * Enforcement strategy for invalid incoming values.
 */
policy: ParameterConstraintPolicy,
/**
 * Reference-specific filtering and recovery constraints.
 */
reference?: ReferenceConstraints,
/**
 * File-specific extension constraints.
 */
file?: FileConstraints, };
export type ParameterEnumDomainPolicy = "Closed" | "Open";
export type ParameterEnumOption = {
/**
 * Stable enum variant id.
 */
variant_id: string,
/**
 * Value represented by this variant.
 */
value: ParamValue,
/**
 * Display label for this variant.
 */
label: string,
/**
 * Optional tags used for filtering/grouping.
 */
tags?: Array<string>,
/**
 * Optional explicit ordering key.
 */
ordering?: number | null, };
export type Participation = "contribute" | "observe" | "modify" | "provide" | "replace" | "publish";
export type PermissionKind = "projectRead" | "projectObserve" | "projectWrite" | "nodeAttach" | "command" | "service" | "event" | "autonomousBehavior" | "file" | "network" | "aiGeneration" | "device" | "gpu" | "sharedStream" | "externalHandle" | "nativeHelper";
export type PermissionNeed = { kind: PermissionKind,
/**
 * Scope declared by the feature owner. Local grants are absent from this descriptor.
 */
scope: LocalId, required: boolean, };
export type PermissionScope = { kind: PermissionKind, scope: LocalId, };
export type PlatformVariant = { id: LocalId, os: LocalId, arch: LocalId, execution: ExecutionClass, path: PackagePath, dependencies?: Array<PackagePath>, };
export type PreparationPolicy = "direct" | "prepare";
export type ProjectFieldChange = {
/**
 * Order of the change in the project.
 */
at: ProjectObservationTime,
/**
 * Stable declaration ID of the changed field.
 */
field: string,
/**
 * Direct source within the granted scope.
 */
source: ProjectObservationSource,
/**
 * Previously committed value.
 */
oldValue: ParamValue,
/**
 * Newly committed value.
 */
newValue: ParamValue, };
export type ProjectObservationPage = {
/**
 * Last scanned event, including events outside the filter.
 */
watermark: ProjectObservationTime | null,
/**
 * Another page was available at capture.
 */
hasMore: boolean,
/**
 * Matching changes in commit order.
 */
changes: Array<ProjectFieldChange>, };
export type ProjectObservationSnapshot = {
/**
 * Project lifetime containing the observed target.
 */
projectGeneration: WireCounter,
/**
 * Document history state represented by these values.
 */
documentRevision: WireCounter,
/**
 * Last event included in the capture.
 */
watermark: ProjectObservationTime | null,
/**
 * Exact typed values by declaration ID.
 */
values: { [key in string]: ParamValue }, };
export type ProjectObservationSource = { "kind": "unattributed" } | { "kind": "target" } | { "kind": "field",
/**
 * Declaration ID of the visible field.
 */
field: string, } | { "kind": "otherNode" };
export type ProjectObservationTime = {
/**
 * Full-width engine tick.
 */
tick: WireCounter,
/**
 * Stabilization pass within the tick.
 */
micro: number,
/**
 * Order within the pass.
 */
seq: number, };
export type ProviderEntry = { childInputs: Array<LocalId>, contract: ContractKey, minor: number, implementation: QualifiedId, version: PackageVersion, descriptor: unknown, revision: ContentDigest, };
export type PublisherDescription = { sdkAbi: number, package: PackageId, name: string, version: PackageVersion, digest: ContentDigest, contracts: Array<ContractDescriptor>, services: Array<ServiceDescriptor>, };
export type QualifiedId = string;
export type RangeConstraint = { "kind": "uniform",
/**
 * Optional minimum bound.
 */
min?: number | null,
/**
 * Optional maximum bound.
 */
max?: number | null, } | { "kind": "components",
/**
 * Optional per-component minimum bounds.
 */
min?: Array<number> | null,
/**
 * Optional per-component maximum bounds.
 */
max?: Array<number> | null, };
export type ReferenceConstraints = {
/**
 * Root scope used by target validation and relative recovery.
 */
root: ReferenceRoot,
/**
 * High-level target family.
 */
target_kind: ReferenceTargetKind,
/**
 * Optional allowed runtime node types.
 *
 * Empty means all node types are accepted.
 */
allowed_node_types?: Array<string>,
/**
 * Optional allowed parameter value kinds (`int`, `float`, `str`, ...).
 *
 * Empty means all parameter kinds are accepted.
 */
allowed_parameter_types?: Array<string>,
/**
 * Whether projection-based compatibility is accepted for typed references.
 *
 * When `false`, only direct type compatibility is accepted.
 */
allow_projections?: boolean,
/**
 * Optional app-defined runtime filter key looked up in the engine registry.
 */
custom_filter_key?: string | null,
/**
 * Optional UI default search filter suggested by the engine/app.
 */
default_search_filter?: string | null, };
export type ReferenceRoot = "EngineRoot" | { "Uuid": NodeUuid } | { "RelativeToOwner": {
/**
 * Decl-id path from the parameter parent. Leading `..` segments ascend to ancestors.
 */
path?: Array<string>, } };
export type ReferenceTargetKind = "AnyNode" | "ParameterOnly";
export type RetirementPolicy = "cancel" | "drainSubmitted";
export type Schema = { "kind": "boolean" } | { "kind": "integer", min: number, max: number, } | { "kind": "number", min: number | null, max: number | null, } | { "kind": "string", maxBytes: number, } | { "kind": "enum", keys: Array<LocalId>, } | { "kind": "uuid" } | { "kind": "reference", targetType: QualifiedId | null, } | { "kind": "resource", class: LocalId, } | { "kind": "record", fields: Array<Field>, } | { "kind": "taggedUnion", tag: string, variants: Array<TaggedVariant>, } | { "kind": "list", minItems: number, maxItems: number, item: Schema, } | { "kind": "packedArray", element: PackedScalar, minItems: number, maxItems: number, } | { "kind": "named", id: LocalId, };
export type SchemaDocument = { root: Schema, definitions: Array<NamedSchema>, };
export type SchemaLimits = { maxSchemaDepth: number, maxSchemaFields: number,
/**
 * Root and descendants when all authored collections reach their declared capacity.
 */
maxAuthoredNodes: number, maxValueDepth: number, maxValues: number, maxPayloadBytes: number, };
export type SelectionScope = "none" | "project" | "item" | "editor";
export type ServiceAvailability = { key: ContractKey, method: LocalId, status: ServiceAvailabilityStatus, };
export type ServiceAvailabilityStatus = { "kind": "available", generation: WireCounter, } | { "kind": "unavailable" } | { "kind": "permissionDenied" };
export type ServiceCancellation = "cancel";
export type ServiceDescriptor = { owner: PackageId, key: ContractKey, minor: number, effect: ServiceEffect, cancellation: ServiceCancellation, methods: Array<ServiceMethod>, execution?: ServiceExecution, events?: Array<NativeServiceEvent>, };
export type ServiceEffect = "readOnly" | "localResource" | "projectCommand";
export type ServiceExecution = "quickJs" | "nativeHelper";
export type ServiceMethod = { id: LocalId, handler?: LocalId, input: SchemaDocument, output: SchemaDocument, budget: FeatureBudget, scope: LocalId, };
export type ServiceRequirement = { owner: PackageId, key: ContractKey, minMinor: number, optional: boolean, methods: Array<LocalId>, };
export type SourceLocation = { file: string, line: number, column: number, };
export type TaggedVariant = { id: LocalId, fields: Array<Field>, };
export type VersionRange = string;
export type WireCounter = string;
