<script lang="ts">
	import { TRIGGER_PARAM_EVENT_TOPIC } from '../../../store/session/custom-events.svelte';
	import { observePresetPreview } from '../../../store/session/preset-preview.svelte';
	import { appState } from '../../../store/workbench.svelte';
	import { untrack } from 'svelte';
	import TriggerEditor from '../inspector/parameters/TriggerEditor.svelte';
	import loadIcon from '../../../style/icons/play.svg';
	import directLoadIcon from '../../../style/icons/preset/direct.svg';
	import type { UiNodeDto } from '../../../types';
	import PresetPreviewValue from './PresetPreviewValue.svelte';
	import { isPresetNode, presetChildren } from './preset-model';
	import { currentPresetProject, inspectPreset, PRESET_LOADED_TOPIC } from './preset-operations';
	import { observeLastLoadedPreset } from './preset-loaded.svelte';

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
	const lastLoaded = observeLastLoadedPreset(
		() => session,
		() => (isPresetNode(node) ? uuid : undefined)
	);
	const latest = $derived(lastLoaded.uuid === uuid);
	const loadSequence = $derived(latest ? session?.getCustomEventSequence(PRESET_LOADED_TOPIC) : 0);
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
		void loadSequence;
		const wasTriggered = triggerSequence;
		if (!owner || !isPresetNode(node) || owner.status !== 'connected' || owner.loading.visible)
			return;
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
		if (
			latest ||
			wasTriggered ||
			owner.selectedNodeId === node.node_id ||
			untrack(() => progress !== null)
		)
			void read();
		return () => {
			disposed = true;
			clearTimeout(timer);
		};
	});
</script>

{#if isPresetNode(node)}
	<span class="preset-row-preview" bind:this={element}>
		{#if row}<PresetPreviewValue {row} />{/if}
		{#if progress !== null}
			<progress class:latest max="1" value={progress} aria-label="Transition progress"></progress>
		{/if}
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

	progress {
		inline-size: 2rem;
		block-size: 0.25rem;
		appearance: none;
		border: 0;
		border-radius: 0.25rem;
		overflow: hidden;
		--progress-color: #75bafe;
		background: var(--gc-color-slider-bg);
	}
	progress.latest {
		--progress-color: #f186b7;
	}
	progress::-webkit-progress-bar {
		background: var(--gc-color-slider-bg);
	}
	progress::-webkit-progress-value {
		background: var(--progress-color);
	}
	progress::-moz-progress-bar {
		background: var(--progress-color);
	}
</style>
