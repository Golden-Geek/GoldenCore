import type {
	Contribution,
	ExtensionViewportFrame,
	ExtensionViewportInput,
	FeatureRequirement,
	PackageDependency,
	PackageManifest,
	ParamValue,
	ProjectObservationPage,
	ProjectObservationSnapshot,
	ServiceAvailability,
	ServiceDescriptor,
	ServiceRequirement
} from './generated/wire.js';

export { schema } from './schema.js';

export type {
	ContractDescriptor,
	Diagnostic,
	HostDescription,
	NativeAccept,
	NativeCredit,
	NativeDirection,
	NativeFeature,
	NativeHello,
	NativeHelperFrame,
	NativeHostFrame,
	NativeIdentity,
	NativeMessage,
	NativeOutcome,
	NativeRoute,
	NativeRouteKey,
	NativeRouteKind,
	NativeVersion,
	NativeVersionRange,
	PackageManifest,
	ProjectObservationPage,
	ProjectObservationSnapshot,
	PublisherDescription,
	SchemaDocument,
	ServiceDescriptor
} from './generated/wire.js';

/** Extended by the selected host and any imported publisher SDKs. */
export interface FeatureContracts {}
export interface ServiceContracts {}

type ExtensionViewInput = {
	readonly title: string;
	readonly fields: Readonly<Record<string, ParamValue>>;
};

/** An isolated view runs in a worker and returns text for the host to render. */
export type ExtensionViewRenderer = (input: ExtensionViewInput) => string | Promise<string>;

/** Prepares the next host-owned canvas and finite capture rules off the input path. */
export type ExtensionViewportRenderer = (input: ExtensionViewInput & {
	readonly interactions: readonly ExtensionViewportInput[];
}) => ExtensionViewportFrame | Promise<ExtensionViewportFrame>;

export type { ExtensionViewportFrame, ExtensionViewportInput } from './generated/wire.js';

type ReadonlyData<T> = T extends object ? { readonly [K in keyof T]: ReadonlyData<T[K]> } : T;
type WithDefaults<T, K extends keyof T> = Omit<T, K> & Partial<Pick<T, K>>;
type AuthorRequirement = WithDefaults<FeatureRequirement, 'minMinor' | 'owner'>;
type AuthorDependency = WithDefaults<PackageDependency, 'optional'>;
type AuthorServiceRequirement = ReadonlyData<WithDefaults<ServiceRequirement, 'minMinor' | 'optional'>>;
type AuthorJson = null | boolean | number | string | readonly AuthorJson[] | { readonly [key: string]: AuthorJson };
type AuthorContribution = ReadonlyData<
	Pick<Contribution, 'id' | 'contract' | 'major' | 'kind'> &
		Partial<Omit<Contribution, 'id' | 'contract' | 'major' | 'kind' | 'data'>>
> & { readonly data?: AuthorJson };
type Metadata = ReadonlyData<
	Pick<PackageManifest, 'id' | 'name' | 'version'> &
		Partial<Omit<PackageManifest,
			'id' | 'name' | 'version' | 'format' | 'sdkAbi' | 'behavior' | 'files' |
			'contributes' | 'publishesServices' | 'usesServices' | 'requires' | 'optional' | 'dependencies'
		>> & {
			requires?: AuthorRequirement[];
			optional?: AuthorRequirement[];
			dependencies?: AuthorDependency[];
		}
>;
type FeatureBinding = { handler: string; kind: 'provide' | 'replace' | 'modify' };
type FeatureHandlers<C extends readonly AuthorContribution[]> = Extract<C[number], FeatureBinding>;
type FeatureKey<C extends AuthorContribution> = `${C['contract']}@${C['major']}`;
type SignatureAt<M, K> = K extends keyof M ? M[K] : never;
type In<S> = S extends { input: infer T } ? T : never;
type Out<S> = S extends { output: infer T } ? T : never;
type FeatureInput<C extends AuthorContribution> = C extends { kind: 'modify'; stage: 'output' }
	? Out<SignatureAt<FeatureContracts, FeatureKey<C>>>
	: In<SignatureAt<FeatureContracts, FeatureKey<C>>>;
type FeatureOutput<C extends AuthorContribution> = C extends { kind: 'modify'; stage: 'input' }
	? In<SignatureAt<FeatureContracts, FeatureKey<C>>>
	: Out<SignatureAt<FeatureContracts, FeatureKey<C>>>;

type ServiceHandler<S extends readonly ReadonlyData<ServiceDescriptor>[]> = {
	[K in S[number] as K['key']]: K['methods'][number];
};
type HandlerRegistration<S extends readonly ReadonlyData<ServiceDescriptor>[]> = {
	[K in keyof ServiceHandler<S>]: ServiceHandler<S>[K] extends infer M
		? M extends { id: string; handler: string } ? M & { key: K } : never
		: never;
}[keyof ServiceHandler<S>];
type MethodSignature<K, M> = SignatureAt<SignatureAt<ServiceContracts, K>, M>;
type RegisteredSignature<R> = R extends { key: infer K; id: infer M } ? MethodSignature<K, M> : never;
type RequiredMethods<U extends readonly AuthorServiceRequirement[], K> =
	Extract<U[number], { key: K }>['methods'][number];

interface FileResource {
	/** Close this file. For a writer, this publishes the complete draft atomically. */
	close(): Promise<void>;
	/** Close and discard any pending writes. */
	discard(): Promise<void>;
}

export interface ReadableFileResource extends FileResource {
	/** Read up to 4096 bytes. An empty array indicates end of file. */
	read(length: number): Promise<Uint8Array>;
}

export interface WritableFileResource extends FileResource {
	/** Append a chunk of up to 4096 bytes to the private draft. */
	write(bytes: Uint8Array): Promise<void>;
}

export interface HttpResource {
	/** Send one request to the selected endpoint. The URL and method come from local approval. */
	request(body?: Uint8Array): Promise<{ readonly status: number; readonly body: Uint8Array }>;
	/** Close this endpoint handle and cancel its pending request. */
	close(): Promise<void>;
}

export interface DeviceResource {
	/** Wait for the next event of up to 4096 bytes. Device history overrun fails this receive. */
	receive(): Promise<Uint8Array>;
	/** Send a command of up to 4096 bytes with approved write access and a localResource effect. */
	send(bytes: Uint8Array): Promise<void>;
	/** Close this handle and cancel its pending receives and sends. */
	close(): Promise<void>;
}

/** A bounded replay cursor for one target and its explicitly granted fields. */
export interface ProjectObservation {
	readonly snapshot: ReadonlyData<ProjectObservationSnapshot>;
	/** Read one page. Another poll is available when hasMore is true. */
	poll(): Promise<ReadonlyData<ProjectObservationPage>>;
	/** Recover a replay gap on the same live target. */
	resnapshot(): Promise<ReadonlyData<ProjectObservationSnapshot>>;
	dispose(): void;
}

type ServiceContext<U extends readonly AuthorServiceRequirement[]> = {
	readonly events: {
		/** Capture a snapshot and subscribe to committed changes on the approved target. */
		subscribe(scope: string, target: string, fields: readonly string[]): Promise<ProjectObservation>;
	};
	readonly features: {
		candidates(contract: keyof FeatureContracts & string): readonly string[];
		/** Call a declared package decision with data only. An explicit provider is exact. */
		invoke<K extends keyof FeatureContracts & string>(
			contract: K, input: In<FeatureContracts[K]>, implementation?: string
		): Promise<Out<FeatureContracts[K]>>;
	};
	readonly resources: {
		/** Open a relative path under a local scope approved for this call. Unclosed files are discarded when the call ends. */
		openFile(scope: string, path: string, mode: 'read'): Promise<ReadableFileResource>;
		openFile(scope: string, path: string, mode: 'write'): Promise<WritableFileResource>;
		openFile(scope: string, path: string, mode: 'read' | 'write'): Promise<ReadableFileResource | WritableFileResource>;
		/** Open a locally approved HTTP(S) endpoint for this call. Requests and replies are bounded to 64 KiB. */
		openHttp(scope: string): Promise<HttpResource>;
		/** Open a locally approved device connection for this call. */
		openDevice(scope: string): Promise<DeviceResource>;
	};
	readonly services: {
		resolve<K extends U[number]['key'] & keyof ServiceContracts,
			M extends RequiredMethods<U, K> & keyof ServiceContracts[K]>(
			service: K,
			method: M
		): ((input: In<MethodSignature<K, M>>) => Promise<Out<MethodSignature<K, M>>>) | null;
	};
};

type ActivationContext<
	C extends readonly AuthorContribution[],
	S extends readonly ReadonlyData<ServiceDescriptor>[],
	U extends readonly AuthorServiceRequirement[]
> = {
	readonly features: {
		bind<N extends FeatureHandlers<C>['handler']>(
			handler: N,
			implementation: (
				input: FeatureInput<Extract<FeatureHandlers<C>, { handler: N }>>
			) => FeatureOutput<Extract<FeatureHandlers<C>, { handler: N }>>
		): void;
	};
	readonly services: {
		bind<N extends HandlerRegistration<S>['handler']>(
			handler: N,
			implementation: (
				input: In<RegisteredSignature<Extract<HandlerRegistration<S>, { handler: N }>>>,
				context: ServiceContext<U>
			) => Out<RegisteredSignature<Extract<HandlerRegistration<S>, { handler: N }>>> |
				Promise<Out<RegisteredSignature<Extract<HandlerRegistration<S>, { handler: N }>>>>
		): void;
		onAvailability(callback: (entries: readonly ServiceAvailability[]) => void): void;
	};
};

type Definition<
	C extends readonly AuthorContribution[],
	S extends readonly ReadonlyData<ServiceDescriptor>[],
	U extends readonly AuthorServiceRequirement[]
> = Metadata & {
	/** Relative paths of assets to include verbatim. */
	readonly assets?: readonly string[];
	/** Browser modules compiled independently to declared .js paths in the archive. */
	readonly ui?: readonly { readonly entry: string; readonly path: string }[];
	readonly contributes?: C;
	readonly publishesServices?: S;
	readonly usesServices?: U;
	activate?(context: ActivationContext<C, S, U>): void | Promise<void>;
};

/** Declares an extension whose metadata is read statically by Golden's compiler. */
export function defineExtension<
	const C extends readonly AuthorContribution[] = [],
	const S extends readonly ReadonlyData<ServiceDescriptor>[] = [],
	const U extends readonly AuthorServiceRequirement[] = []
>(definition: Definition<C, S, U>): Definition<C, S, U>;
