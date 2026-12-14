<script lang="ts">
	import { TRIGGER_PARAM_EVENT_TOPIC } from '../../../store/session/custom-events.svelte';
	import { observePresetPreview } from '../../../store/session/preset-preview.svelte';
	import { appState } from '../../../store/workbench.svelte';
	import TriggerEditor from '../inspector/parameters/TriggerEditor.svelte';
	import loadIcon from '../../../style/icons/preset/load.svg';
	import directLoadIcon from '../../../style/icons/preset/direct.svg';
	import type { UiNodeDto } from '../../../types';
	import PresetPreviewValue from './PresetPreviewValue.svelte';
	import { isPresetNode, presetChildren } from './preset-model';
	import { currentPresetProject, inspectPreset } from './preset-operations';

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
	const triggerSequence = $derived(
		load ? session?.getCustomEventSequence(TRIGGER_PARAM_EVENT_TOPIC, load.node_id) : 0
	);
	let progress = $state<number | null>(null);

	$effect(() => {
		const target = element?.closest('.outliner-item-content');
		if (!target || !isPresetNode(node)) return;
		return observePresetPreview(target, { preview, kind: 'preset', uuid, hover: true }).destroy;
	});

	$effect(() => {
		const owner = session;
		const preset = uuid;
		const generation = owner?.projectGeneration ?? null;
		void owner?.currentHistoryStateId;
		void triggerSequence;
		if (!owner || !isPresetNode(node)) return;
		let disposed = false;
		let timer: ReturnType<typeof setTimeout>;
		async function read() {
			if (!owner || !currentPresetProject(owner, generation)) return;
			try {
				const result = await inspectPreset(owner, { kind: 'progress', preset });
				if (disposed || !currentPresetProject(owner, generation)) return;
				progress = result.elapsedFraction;
				if (progress !== null) timer = setTimeout(read, 120);
			} catch {
				if (!disposed) progress = null;
			}
		}
		if (triggerSequence || owner.selectedNodeId === node.node_id) void read();
		return () => {
			disposed = true;
			clearTimeout(timer);
		};
	});
</script>

{#if isPresetNode(node)}
	<span class="preset-row-preview" bind:this={element}>
		{#if row}<PresetPreviewValue {row} />{/if}
		{#if progress !== null}<progress max="1" value={progress} aria-label="Transition progress"
			></progress
			>{/if}
		{#if load}<TriggerEditor
				node={load}
				layoutMode="widget"
				iconSrc={loadIcon}
				accessibleLabel={'Load ' + node.meta.label} />{/if}
		{#if directLoad}<TriggerEditor
				node={directLoad}
				layoutMode="widget"
				iconSrc={directLoadIcon}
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
		background-color: var(--gc-color-control-bg, #343c4a);
	}
	.preset-row-preview :global(.trigger img) {
		inline-size: 11px;
		block-size: 11px;
		padding: 0;
	}

	progress {
		width: 2rem;
	}
</style>
