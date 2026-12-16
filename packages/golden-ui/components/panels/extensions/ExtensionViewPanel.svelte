<script lang="ts">
	import { onDestroy, untrack } from 'svelte';
	import type { PanelProps, PanelState } from '../../../dockview/panel-types';
	import type { ExtensionViewContent } from '../../../generated/extension_contracts/ExtensionViewContent';
	import type { ExtensionViewRequest } from '../../../generated/extension_contracts/ExtensionViewRequest';
	import type { ExtensionViewportGestureRequest } from '../../../generated/extension_contracts/ExtensionViewportGestureRequest';
	import { extensionViews } from '../../../store/extension-views.svelte';
	import { appState } from '../../../store/workbench.svelte';
	import ExtensionViewFrame from './ExtensionViewFrame.svelte';
	import ExtensionViewportView from './ExtensionViewportView.svelte';

	let { params }: PanelProps = $props();
	let panel = $state(untrack(() => params));
	export function setPanelState(next: PanelState): void {
		panel = next.params;
	}

	const session = $derived(appState.session);
	const view = $derived(extensionViews(session).find(({ id }) => id === panel.editor));
	const target = $derived(
		typeof panel.targetUuid === 'string'
			? session?.graph.state.nodesById.getByUuid(panel.targetUuid)
			: undefined
	);
	const active = $derived(
		Boolean(
			target &&
			view &&
			target.authored_type === view.target &&
			session?.status === 'connected' &&
			!session.loading.visible &&
			session.isNodeEnabledInHierarchy(target.node_id)
		)
	);
	const parent = $derived(target ? session?.graph.state.parentById.get(target.node_id) : undefined);
	const key = $derived(
		active && view && target && session?.projectGeneration
			? `${session.snapshotGeneration}:${session.projectGeneration}:${view.id}:${view.generation}:${target.uuid}:${target.node_id}:${parent ?? ''}`
			: null
	);
	const signature = $derived.by(() => {
		if (!target || !view || !session) return '';
		const fields = target.children
			.map((id) => session.graph.state.nodesById.get(id))
			.filter((child) => child?.data.kind === 'parameter' && view.fields.includes(child.decl_id))
			.map((child) => (child?.data.kind === 'parameter' ? child.data.param.value : null));
		return JSON.stringify([target.meta.label, ...fields]);
	});

	type Read = {
		key: string;
		read: NonNullable<NonNullable<typeof session>['client']['readExtensionView']>;
		request: Omit<ExtensionViewRequest, 'includeSource' | 'attachment'>;
	};
	let pending: Read | null = null;
	let running = false;
	let closed = false;
	let entry = $state<{ key: string; request: Read['request']; content: ExtensionViewContent }>();
	let failure = $state<{ key: string; message: string }>();
	const shellUrl = $derived(session?.client.extensionViewShellUrl?.());

	async function drain() {
		if (running) return;
		running = true;
		try {
			while (pending && !closed) {
				const next = pending;
				pending = null;
				const previous = entry?.key === next.key ? entry.content : undefined;
				try {
					const content = await next.read({
						...next.request,
						attachment: previous?.attachment,
						includeSource: previous === undefined
					});
					if (closed || key !== next.key) continue;
					entry = {
						key: next.key,
						request: next.request,
						content: { ...content, source: content.source ?? previous?.source }
					};
					failure = undefined;
				} catch (error) {
					if (closed || key !== next.key) continue;
					entry = undefined;
					failure = {
						key: next.key,
						message: error instanceof Error ? error.message : String(error)
					};
				}
			}
		} finally {
			running = false;
		}
	}

	async function sendGesture(payload: ExtensionViewportGestureRequest) {
		if (!session) throw new Error('The workbench connection is unavailable.');
		await session.sendIntent({
			kind: 'invokeAppOperation',
			namespace: 'golden.extension-viewport',
			operation: 'gesture',
			payload
		});
	}

	$effect(() => {
		void signature;
		if (!key || !view || !target || !session?.client.readExtensionView) {
			pending = null;
			entry = undefined;
			return;
		}
		pending = {
			key,
			read: session.client.readExtensionView,
			request: {
				id: view.id,
				target: target.uuid,
				targetNode: String(target.node_id),
				generation: view.generation,
				projectGeneration: String(session.projectGeneration)
			}
		};
		untrack(() => {
			void drain();
		});
	});

	onDestroy(() => {
		closed = true;
		pending = null;
	});
</script>

<section class="extension-editor" aria-label={view?.label ?? 'Extension Editor'}>
	{#if key && entry?.key === key && shellUrl && view}
		{#key key}
			{#if view.surface === 'viewport'}
				<ExtensionViewportView
					identity={key}
					{shellUrl}
					label={view.label}
					content={entry.content}
					view={{ ...entry.request, attachment: entry.content.attachment, includeSource: false }}
					editableTools={view.editableTools}
					{sendGesture} />
			{:else}
				<ExtensionViewFrame {shellUrl} label={view.label} content={entry.content} />
			{/if}
		{/key}
	{:else if key && failure?.key === key}
		<p role="status">{failure.message}</p>
	{:else if !view}
		<p role="status">The extension editor or its read grant is unavailable.</p>
	{:else if !active}
		<p role="status">The editor target is unavailable or inactive.</p>
	{:else}
		<p role="status">Opening extension editor…</p>
	{/if}
</section>

<style>
	.extension-editor {
		display: grid;
		inline-size: 100%;
		block-size: 100%;
	}
	p {
		margin: 0.75rem;
	}
</style>
