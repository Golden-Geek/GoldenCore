<script lang="ts">
	import { untrack } from 'svelte';
	import { SvelteMap } from 'svelte/reactivity';
	import type { PanelProps, PanelState } from '../../../dockview/panel-types';
	import { appState } from '../../../store/workbench.svelte';
	import TextParameterEditor from './TextParameterEditor.svelte';
	import { isTextEditorWidget, textWidgetHint } from './text-parameter';

	let { panelId, params }: PanelProps = $props();
	let target = $state(untrack(() => params.parameterUuid));
	export function setPanelState(next: PanelState): void {
		target = next.params.parameterUuid;
	}

	const session = $derived(appState.session);
	const generation = $derived(session?.snapshotGeneration);
	const targetNode = $derived(
		typeof target === 'string' ? session?.graph.state.nodesById.getByUuid(target) : null
	);
	const node = $derived(
		targetNode?.data.kind === 'parameter' &&
			targetNode.data.param.value.kind === 'str' &&
			isTextEditorWidget(textWidgetHint(targetNode.data.param))
			? targetNode
			: null
	);
	const drafts = $derived.by(() => {
		// Unsaved text belongs to this project, not to the layout or a replacement graph.
		void session;
		void generation;
		return new SvelteMap<string, string>();
	});
</script>

<section class="text-editor-panel" aria-label="Text Editor" data-panel-id={panelId}>
	{#if node && session && !session.loading.visible}
		{#key `${generation}:${node.uuid}`}
			<TextParameterEditor {node} {session} {drafts} />
		{/key}
	{:else}
		<p>Open a multiline text or code parameter from the Inspector.</p>
	{/if}
</section>

<style>
	.text-editor-panel {
		display: flex;
		flex-direction: column;
		inline-size: 100%;
		block-size: 100%;
		min-inline-size: 0;
		min-block-size: 0;
	}

	p {
		margin: 0;
		padding: 0.8rem;
		color: color-mix(in srgb, var(--gc-color-text) 65%, transparent);
		font-size: 0.8rem;
	}
</style>
