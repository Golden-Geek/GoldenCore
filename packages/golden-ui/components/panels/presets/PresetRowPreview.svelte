<script lang="ts">
	import { observePresetPreview } from '../../../store/session/preset-preview.svelte';
	import { appState } from '../../../store/workbench.svelte';
	import type { UiNodeDto } from '../../../types';
	import PresetLoadButtons from './PresetLoadButtons.svelte';
	import PresetPreviewValue from './PresetPreviewValue.svelte';
	import { isPresetNode } from './preset-model';

	let { node }: { node: UiNodeDto } = $props();
	const session = $derived(appState.session);
	const preview = $derived(session?.presetPreview);
	const row = $derived(preview?.preset(node.uuid));
	let element = $state<HTMLSpanElement>();
	const uuid = $derived(node.uuid);
	$effect(() => {
		const target = element?.closest('.outliner-item-content');
		if (!target || !isPresetNode(node)) return;
		return observePresetPreview(target, { preview, kind: 'preset', uuid, hover: true }).destroy;
	});
</script>

{#if isPresetNode(node)}
	<span class="preset-row-preview" bind:this={element}>
		{#if row}<PresetPreviewValue {row} maximumFractionDigits={3} />{/if}
		<PresetLoadButtons preset={node} />
	</span>
{/if}

<style>
	.preset-row-preview {
		display: flex;
		align-items: center;
		gap: 3px;
		min-width: 0;
		max-width: 19rem;
	}
</style>
