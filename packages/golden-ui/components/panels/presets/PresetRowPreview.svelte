<script lang="ts">
	import { observePresetPreview } from '../../../store/session/preset-preview.svelte';
	import { appState } from '../../../store/workbench.svelte';
	import type { UiNodeDto } from '../../../types';
	import PresetPreviewValue from './PresetPreviewValue.svelte';

	let { node }: { node: UiNodeDto } = $props();
	const preview = $derived(appState.session?.presetPreview);
	const row = $derived(preview?.preset(node.uuid));
</script>

<span
	class="preset-row-preview"
	class:active={!!row}
	use:observePresetPreview={{ preview, kind: 'preset', uuid: node.uuid }}>
	{#if row}<PresetPreviewValue {row} />{/if}
</span>

<style>
	.preset-row-preview {
		display: block;
		min-inline-size: 1px;
		min-block-size: 1em;
		max-inline-size: 9rem;
	}
	.preset-row-preview.active {
		margin-inline-start: 0.15rem;
	}
</style>
