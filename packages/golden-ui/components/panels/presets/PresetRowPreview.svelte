<script lang="ts">
	import { observePresetPreview } from '../../../store/session/preset-preview.svelte';
	import { appState } from '../../../store/workbench.svelte';
	import TriggerEditor from '../inspector/parameters/TriggerEditor.svelte';
	import loadIcon from '../../../style/icons/play.svg';
	import directLoadIcon from '../../../style/icons/preset/direct.svg';
	import type { UiNodeDto } from '../../../types';
	import PresetPreviewValue from './PresetPreviewValue.svelte';
	import { isPresetNode, presetChildren } from './preset-model';
	import PresetLoadProgress from './PresetLoadProgress.svelte';

	let { node }: { node: UiNodeDto } = $props();
	const session = $derived(appState.session);
	const preview = $derived(session?.presetPreview);
	const row = $derived(preview?.preset(node.uuid));
	let element = $state<HTMLSpanElement>();
	const uuid = $derived(node.uuid);
	const load = $derived(
		presetChildren(session?.graph.state ?? null, node).find((child) => child.decl_id === 'load')
	);
	const directLoad = $derived(
		presetChildren(session?.graph.state ?? null, node).find(
			(child) => child.decl_id === 'direct_load'
		)
	);

	$effect(() => {
		const target = element?.closest('.outliner-item-content');
		if (!target || !isPresetNode(node)) return;
		return observePresetPreview(target, { preview, kind: 'preset', uuid, hover: true }).destroy;
	});

</script>

{#if isPresetNode(node)}
	<span class="preset-row-preview" bind:this={element}>
		{#if row}<PresetPreviewValue {row} />{/if}
		<PresetLoadProgress preset={uuid} />
		{#if load}<TriggerEditor
				node={load}
				layoutMode="widget"
				iconOnly
				iconSrc={loadIcon}
				iconAccent="#78b8ed"
				accessibleLabel={'Load ' + node.meta.label} />{/if}
		{#if directLoad}<TriggerEditor
				node={directLoad}
				layoutMode="widget"
				iconOnly
				iconSrc={directLoadIcon}
				iconAccent="#95aaf1"
				accessibleLabel={'Direct Load ' + node.meta.label} />{/if}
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
	.preset-row-preview :global(button.trigger.widget-layout) {
		border-radius: 4px;
		inline-size: 20px;
		block-size: 18px;
		flex: 0 0 auto;
	}
</style>
