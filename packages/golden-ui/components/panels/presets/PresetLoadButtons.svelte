<script lang="ts">
	import { appState } from '../../../store/workbench.svelte';
	import loadIcon from '../../../style/icons/play.svg';
	import directLoadIcon from '../../../style/icons/preset/direct.svg';
	import type { UiNodeDto } from '../../../types';
	import TriggerEditor from '../inspector/parameters/TriggerEditor.svelte';
	import { presetChildren } from './preset-model';

	let { preset }: { preset: UiNodeDto } = $props();
	const children = $derived(presetChildren(appState.session?.graph.state ?? null, preset));
	const load = $derived(children.find((child) => child.decl_id === 'load'));
	const directLoad = $derived(children.find((child) => child.decl_id === 'direct_load'));
</script>

{#if load || directLoad}
	<span class="preset-load-buttons">
		{#if load}
			<TriggerEditor
				node={load}
				layoutMode="widget"
				iconOnly
				iconSrc={loadIcon}
				iconAccent="#78b8ed"
				accessibleLabel={`Load ${preset.meta.label}`} />
		{/if}
		{#if directLoad}
			<TriggerEditor
				node={directLoad}
				layoutMode="widget"
				iconOnly
				iconSrc={directLoadIcon}
				iconAccent="#95aaf1"
				accessibleLabel={`Direct Load ${preset.meta.label}`} />
		{/if}
	</span>
{/if}

<style>
	.preset-load-buttons {
		display: flex;
		align-items: center;
		gap: 3px;
		flex: none;
	}
	.preset-load-buttons :global(button.trigger.widget-layout) {
		border-radius: 4px;
		inline-size: 20px;
		block-size: 18px;
	}
</style>
