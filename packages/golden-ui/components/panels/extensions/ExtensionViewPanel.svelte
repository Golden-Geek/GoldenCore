<script lang="ts">
	import { onDestroy, untrack } from 'svelte';
	import type { PanelProps, PanelState } from '../../../dockview/panel-types';
	import type { ExtensionViewContent } from '../../../generated/extension_contracts/ExtensionViewContent';
	import type { Diagnostic } from '../../../generated/extension_contracts/Diagnostic';
	import type { ExtensionViewPosition } from '../../../generated/extension_contracts/ExtensionViewPosition';
	import type { ExtensionViewRequest } from '../../../generated/extension_contracts/ExtensionViewRequest';
	import type { ExtensionViewportGestureRequest } from '../../../generated/extension_contracts/ExtensionViewportGestureRequest';
	import { extensionViews } from '../../../store/extension-views.svelte';
	import { appState } from '../../../store/workbench.svelte';
	import ExtensionViewFrame from './ExtensionViewFrame.svelte';
	import ExtensionViewportView from './ExtensionViewportView.svelte';
	import { useExtensionViewportBackground } from './viewport-background';
	import { useExtensionViewTools } from './view-tools';

	let { params }: PanelProps = $props();
	let panel = $state(untrack(() => params));
	export function setPanelState(next: PanelState): void {
		panel = next.params;
	}

	const session = $derived(appState.session);
	const view = $derived(extensionViews(session).find(({ id }) => id === panel.editor));
	const followsSelection = $derived(typeof panel.targetUuid !== 'string');
	const target = $derived.by(() => {
		if (!session || !view) return;
		const graph = session.graph.state;
		if (typeof panel.targetUuid === 'string') return graph.nodesById.getByUuid(panel.targetUuid);
		const selected = session.selectedNodeId;
		if (selected === null) return;
		for (let id: number | undefined = selected; id !== undefined; id = graph.parentById.get(id)) {
			const node = graph.nodesById.get(id);
			if (node?.authored_type === view.target) return node;
		}
		const children = graph.nodesById.get(selected)?.children ?? [];
		return children.flatMap((id) => {
			const node = graph.nodesById.get(id);
			return node?.node_type === 'folder' && !node.authored_type
				? node.children.map((child) => graph.nodesById.get(child))
				: [node];
		})
			.find((node) => node?.authored_type === view.target);
	});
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
	const resolveBackground = useExtensionViewportBackground();
	const Tools = useExtensionViewTools();
	let frame = $state<ReturnType<typeof ExtensionViewFrame>>();
	const Background = $derived(
		view && target && session ? resolveBackground?.(view, target, session) : undefined
	);
	const parent = $derived(target ? session?.graph.state.parentById.get(target.node_id) : undefined);
	const identity = $derived(
		active && view && target && session?.projectGeneration
			? `${session.snapshotGeneration}:${session.projectGeneration}:${view.id}:${target.uuid}:${target.node_id}:${parent ?? ''}`
			: null
	);
	const key = $derived(identity && view ? `${identity}:${view.generation}` : null);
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
	let rendererFault = $state<{ key: string; issue: Diagnostic }>();
	const current = $derived(entry?.key === key ? entry : undefined);
	const rendererKey = $derived(key && current ? `${key}:${current.content.attachment}` : key);
	const attachedView = $derived(current && {
		...current.request, attachment: current.content.attachment, includeSource: false
	});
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

	async function reportRendererFailure(position: ExtensionViewPosition | undefined, attachedKey: string) {
		const resolve = session?.client.resolveExtensionViewFailure;
		if (!position || !resolve || !attachedView || rendererKey !== attachedKey) return;
		try {
			const issue = await resolve({ view: attachedView, position });
			if (!closed && rendererKey === attachedKey) rendererFault = { key: attachedKey, issue };
		} catch {
			// The panel already shows its failure and may have lost its attachment.
		}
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
	{#if identity && shellUrl && view?.surface === 'viewport' && failure?.key !== key}
		<ExtensionViewportView
			{identity}
			{rendererKey}
			{shellUrl}
			label={view.label}
			content={current?.content}
			view={attachedView}
			editableTools={view.editableTools}
			viewportActions={view.actions}
			background={Background && current ? background : undefined}
			{sendGesture}
			onFailure={reportRendererFailure} />
	{:else if rendererKey && current && shellUrl && view}
		{#key rendererKey}
			<ExtensionViewFrame
				bind:this={frame}
				{shellUrl}
				label={view.label}
				content={current.content}
				{rendererKey}
				onFailure={reportRendererFailure} />
			{#if Tools && session && attachedView && frame}
				{@const attachedFrame = frame}
				<Tools
					view={attachedView}
					{session}
					invokeAction={attachedFrame.invokeAction} />
			{/if}
		{/key}
	{:else if key && failure?.key === key}
		<p role="status">{failure.message}</p>
	{:else if !view}
		<p role="status">The extension editor or its read grant is unavailable.</p>
	{:else if followsSelection && !target}
		<p role="status">Select a compatible item to use {view.label}.</p>
	{:else if !active}
		<p role="status">The editor target is unavailable or inactive.</p>
	{:else}
		<p role="status">Opening extension editor…</p>
	{/if}
	{#if rendererFault && rendererFault.key === rendererKey && rendererFault.issue.details.source}
		{@const source = rendererFault.issue.details.source}
		<details>
			<summary>Renderer source location</summary>
			<code>{source.file}:{source.line}:{source.column}</code>
			<p>{rendererFault.issue.details.recovery}</p>
		</details>
	{/if}
</section>

{#snippet background(onaspect: (aspect: number) => void)}
	{#if Background && target && session}
		<Background {target} {session} {onaspect} />
	{/if}
{/snippet}

<style>
	.extension-editor {
		display: grid;
		inline-size: 100%;
		block-size: 100%;
		grid-template-rows: minmax(0, 1fr) auto;
	}
	.extension-editor:not(:has([data-native-preview-backdrop])) {
		background-color: var(--gc-color-panel);
	}
	p {
		margin: 0.75rem;
	}
	details {
		padding: 0.35rem 0.6rem;
		overflow-wrap: anywhere;
	}
</style>
