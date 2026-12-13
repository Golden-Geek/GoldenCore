<script lang="ts">
	import { getContext } from 'svelte';
	import type { PanelProps, PanelState } from '../../dockview/panel-types';
	import {
		extensionPanelProtocol,
		extensionPanelTypePrefix,
		type ExtensionPanelControls,
		type ExtensionPanelMessage,
		type ExtensionPanelTarget
	} from '../../extensions/panel';
	import {
		dispatchPanelCall,
		extensionPanelCatalogContext,
		newPanelNonce,
		projectPanelTarget,
		readPanelControls,
		resolvePanelTarget,
		type ExtensionPanelCatalog
	} from '../../extensions/panel-host';
	import {
		extensionPanelFrameContext,
		type ExtensionPanelFrameProvider
	} from '../../extensions/panel-frame';
	import { appState } from '../../store/workbench.svelte';
	import {
		extensionPanelInputContext,
		extensionPanelViewContext,
		type ExtensionPanelInputProvider,
		type ExtensionPanelViewProvider
	} from '../../extensions/panel-view';
	import { isRecord } from '../../transport/codecs/values';
	import ExtensionPanelControlsView from './ExtensionPanelControls.svelte';

	let { panelApi, panelType, params, title }: PanelProps = $props();
	const catalog = getContext<ExtensionPanelCatalog>(extensionPanelCatalogContext);
	const viewProvider = getContext<ExtensionPanelViewProvider | undefined>(
		extensionPanelViewContext
	);
	const inputProvider = getContext<ExtensionPanelInputProvider | undefined>(
		extensionPanelInputContext
	);
	const frameProvider = getContext<ExtensionPanelFrameProvider | undefined>(
		extensionPanelFrameContext
	);
	let panelState = $state.raw<PanelState>();
	const id = $derived(panelType.slice(extensionPanelTypePrefix.length));
	const descriptor = $derived(catalog.find(id));
	const boundUuid = $derived.by(() => {
		const uuid = (panelState?.params ?? params).extensionTargetUuid;
		return typeof uuid === 'string' ? uuid : undefined;
	});
	const session = $derived(appState.session);
	const targetNode = $derived(
		session && descriptor ? resolvePanelTarget(session, descriptor, boundUuid) : undefined
	);
	const panelTarget = $derived(session ? projectPanelTarget(session, targetNode) : null);
	const nativeView = $derived(descriptor && viewProvider?.(descriptor, targetNode));
	const View = $derived(nativeView?.component);
	const embedPackage = $derived(nativeView?.embedPackage === true);
	let frame = $state<HTMLIFrameElement>();
	let src = $state<string>();
	let connection = $state.raw<MessagePort>();
	let controls = $state.raw<ExtensionPanelControls>();
	let visible = $state(false);
	let frameRequest: AbortController | undefined;
	let lastPublished: { port: MessagePort; target: ExtensionPanelTarget | null } | undefined;

	$effect(() => {
		if (descriptor && title === id) panelApi.setTitle(descriptor.label);
	});
	$effect(() =>
		panelApi.observeVisibility((next) => {
			visible = next;
			if (!next) frameRequest?.abort();
		})
	);
	$effect(() => {
		connection?.postMessage({ kind: 'visibility', visible } satisfies ExtensionPanelMessage);
	});

	$effect(() => {
		const active = session;
		const panel = descriptor;
		const generation = active?.projectGeneration;
		const targetUuid = boundUuid;
		if (
			!active ||
			active.status !== 'connected' ||
			!panel ||
			generation == null ||
			(View && !embedPackage)
		)
			return;
		const challenge = newPanelNonce();
		let closeConnection: (() => void) | undefined;
		const connect = (event: MessageEvent<unknown>): void => {
			if (
				event.source !== frame?.contentWindow ||
				event.origin !== 'null' ||
				!isRecord(event.data) ||
				event.data.protocol !== extensionPanelProtocol ||
				event.data.challenge !== challenge ||
				event.ports.length !== 1
			)
				return;
			closeConnection?.();
			const port = event.ports[0];
			const lifetime = new AbortController();
			const pending = new Set<number>();
			closeConnection = () => {
				lifetime.abort();
				frameRequest = undefined;
				port.postMessage({ kind: 'close' } satisfies ExtensionPanelMessage);
				port.close();
			};
			const reply = (message: ExtensionPanelMessage): void => {
				if (!lifetime.signal.aborted) port.postMessage(message);
			};
			port.onmessage = ({ data }: MessageEvent<unknown>) => {
				if (!isRecord(data) || typeof data.id !== 'number' || !Number.isSafeInteger(data.id))
					return;
				const requestId = data.id;
				if (pending.has(requestId)) return;
				if (data.kind === 'controls') {
					try {
						controls = readPanelControls(data.controls);
						reply({ kind: 'result', id: requestId, value: null });
					} catch (error) {
						reply({
							kind: 'error',
							id: requestId,
							message: error instanceof Error ? error.message : String(error)
						});
					}
					return;
				}
				if (pending.size >= 8) {
					reply({ kind: 'error', id: requestId, message: 'Too many active panel requests' });
					return;
				}
				if (data.kind === 'frame') {
					const target = resolvePanelTarget(active, panel, targetUuid);
					const after = typeof data.after === 'string' ? data.after : undefined;
					if (
						!frameProvider ||
						!visible ||
						!target ||
						frameRequest ||
						(after !== undefined && after.length > 256)
					) {
						reply({ kind: 'frame', id: requestId, frame: null });
						return;
					}
					const request = new AbortController();
					const signal = AbortSignal.any([lifetime.signal, request.signal]);
					frameRequest = request;
					pending.add(requestId);
					void Promise.resolve()
						.then(() => frameProvider({ session: active, panel, target, after, signal }))
						.then(
							(frame) => {
								const current = resolvePanelTarget(active, panel, targetUuid);
								reply({
									kind: 'frame',
									id: requestId,
									frame: !signal.aborted && current?.uuid === target.uuid ? frame : null
								});
							},
							(error: unknown) =>
								reply(
									signal.aborted
										? { kind: 'frame', id: requestId, frame: null }
										: {
												kind: 'error',
												id: requestId,
												message: error instanceof Error ? error.message : String(error)
											}
								)
						)
						.finally(() => {
							if (frameRequest === request) frameRequest = undefined;
							pending.delete(requestId);
						});
					return;
				}
				pending.add(requestId);
				const run = async () => {
					if (data.kind === 'input') {
						const target = resolvePanelTarget(active, panel, targetUuid);
						if (
							!inputProvider ||
							!visible ||
							!target ||
							typeof data.name !== 'string' ||
							data.name.length > 64 ||
							!(data.bytes instanceof Uint8Array) ||
							data.bytes.byteLength > 4096
						)
							throw new Error('Panel input is unavailable');
						await inputProvider({
							session: active,
							panel,
							target,
							name: data.name,
							bytes: data.bytes
						});
						return null;
					}
					return dispatchPanelCall(data, {
						session: active,
						panel,
						generation,
						boundUuid: targetUuid,
						signal: lifetime.signal
					});
				};
				void run()
					.then(
						(value) => reply({ kind: 'result', id: requestId, value }),
						(error: unknown) =>
							reply({
								kind: 'error',
								id: requestId,
								message: error instanceof Error ? error.message : String(error)
							})
					)
					.finally(() => pending.delete(requestId));
			};
			connection = port;
		};
		window.addEventListener('message', connect);
		src = `${panel.url}#goldenPanel=${challenge}`;
		return () => {
			window.removeEventListener('message', connect);
			closeConnection?.();
			connection = undefined;
			controls = undefined;
			src = undefined;
		};
	});

	function hasSameTarget(
		previous: ExtensionPanelTarget | null,
		current: ExtensionPanelTarget | null
	): boolean {
		if (previous === current) return true;
		if (
			!previous ||
			!current ||
			previous.uuid !== current.uuid ||
			previous.label !== current.label ||
			previous.typeId !== current.typeId ||
			previous.schemaVersion !== current.schemaVersion ||
			previous.parameters.length !== current.parameters.length
		)
			return false;
		return current.parameters.every((parameter, index) => {
			const before = previous.parameters[index];
			const value = parameter.value;
			return (
				parameter.path === before.path &&
				parameter.label === before.label &&
				parameter.readOnly === before.readOnly &&
				(value === before.value ||
					(value.kind === 'reference' &&
						before.value.kind === 'reference' &&
						value.uuid === before.value.uuid))
			);
		});
	}

	$effect(() => {
		if (!connection) {
			lastPublished = undefined;
			return;
		}
		if (lastPublished?.port === connection && hasSameTarget(lastPublished.target, panelTarget))
			return;
		lastPublished = { port: connection, target: panelTarget };
		connection.postMessage({
			kind: 'target',
			target: $state.snapshot(panelTarget)
		} satisfies ExtensionPanelMessage);
	});

	export function setPanelState(next: PanelState): void {
		panelState = next;
	}
</script>

{#snippet packagePanel()}
	{#if src && descriptor}
		{#key src}
			<iframe
				bind:this={frame}
				{src}
				title={descriptor.label}
				sandbox="allow-scripts"
				referrerpolicy="no-referrer"></iframe>
		{/key}
	{/if}
{/snippet}

{#if View && session}
	<View
		{session}
		target={targetNode ?? undefined}
		{visible}
		packagePanel={embedPackage ? packagePanel : undefined} />
{:else if src && descriptor}
	<div class="editor">
		<div class="layout">
			{@render packagePanel()}
			{#if session && targetNode && controls}
				<ExtensionPanelControlsView {session} target={targetNode} {controls} />
			{/if}
		</div>
	</div>
{:else}
	<p class="status" role="status">
		{#if catalog.status === 'loading'}
			Loading extension panel…
		{:else if catalog.status === 'unavailable'}
			The extension panel catalog is unavailable.
		{:else if !descriptor}
			Install the package for {id} to restore this panel.
		{/if}
	</p>
{/if}

<style>
	.editor {
		inline-size: 100%;
		block-size: 100%;
		container-type: inline-size;
	}

	.layout {
		display: flex;
		block-size: 100%;
		min-block-size: 0;
	}

	iframe {
		display: block;
		flex: 1;
		min-inline-size: 0;
		inline-size: 100%;
		min-block-size: 0;
		border: 0;
	}

	@container (max-width: 35rem) {
		.layout {
			flex-direction: column;
		}
	}

	.status {
		margin: 1rem;
		color: var(--gc-color-text);
	}
</style>
