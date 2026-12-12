<script lang="ts">
	import { getContext } from 'svelte';
	import type { PanelProps, PanelState } from '../../dockview/panel-types';
	import {
		extensionPanelProtocol,
		extensionPanelTypePrefix,
		type ExtensionPanelMessage,
		type ExtensionPanelTarget
	} from '../../extensions/panel';
	import {
		dispatchPanelCall,
		extensionPanelCatalogContext,
		newPanelNonce,
		projectPanelTarget,
		resolvePanelTarget,
		type ExtensionPanelCatalog
	} from '../../extensions/panel-host';
	import { appState } from '../../store/workbench.svelte';
	import { isRecord } from '../../transport/codecs/values';

	let { panelApi, panelType, params, title }: PanelProps = $props();
	const catalog = getContext<ExtensionPanelCatalog>(extensionPanelCatalogContext);
	let panelState = $state.raw<PanelState>();
	const id = $derived(panelType.slice(extensionPanelTypePrefix.length));
	const descriptor = $derived(catalog.find(id));
	const boundUuid = $derived.by(() => {
		const uuid = (panelState?.params ?? params).extensionTargetUuid;
		return typeof uuid === 'string' ? uuid : undefined;
	});
	const session = $derived(appState.session);
	const panelTarget = $derived(
		session && descriptor
			? projectPanelTarget(session, resolvePanelTarget(session, descriptor, boundUuid))
			: null
	);
	let frame = $state<HTMLIFrameElement>();
	let src = $state<string>();
	let connection = $state.raw<MessagePort>();
	let visible = $state(false);
	let lastPublished: { port: MessagePort; target: ExtensionPanelTarget | null } | undefined;

	$effect(() => {
		if (descriptor && title === id) panelApi.setTitle(descriptor.label);
	});
	$effect(() =>
		panelApi.observeVisibility((next) => {
			visible = next;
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
		if (!active || active.status !== 'connected' || !panel || generation == null) return;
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
				if (pending.size >= 8) {
					reply({ kind: 'error', id: requestId, message: 'Too many active panel requests' });
					return;
				}
				pending.add(requestId);
				void dispatchPanelCall(data, {
					session: active,
					panel,
					generation,
					boundUuid: targetUuid,
					signal: lifetime.signal
				})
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

{#if src && descriptor}
	{#key src}
		<iframe
			bind:this={frame}
			{src}
			title={descriptor.label}
			sandbox="allow-scripts"
			referrerpolicy="no-referrer"></iframe>
	{/key}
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
	iframe {
		display: block;
		inline-size: 100%;
		block-size: 100%;
		border: 0;
	}

	.status {
		margin: 1rem;
		color: var(--gc-color-text);
	}
</style>
