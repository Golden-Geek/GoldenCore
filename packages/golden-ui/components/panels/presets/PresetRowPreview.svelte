<script lang="ts">
	import { observePresetPreview } from '../../../store/session/preset-preview.svelte';
	import { appState } from '../../../store/workbench.svelte';
	import playIcon from '../../../style/icons/play.svg';
	import type { UiNodeDto } from '../../../types';
	import PresetPreviewValue from './PresetPreviewValue.svelte';
	import { isPresetNode } from './preset-model';
	import { currentPresetProject, editPreset, inspectPreset } from './preset-operations';

	let { node }: { node: UiNodeDto } = $props();
	const session = $derived(appState.session);
	const preview = $derived(session?.presetPreview);
	const row = $derived(preview?.preset(node.uuid));
	let element = $state<HTMLSpanElement>();
	let pending = $state(false);
	let progress = $state<number | null>(null);
	let loadCount = $state(0);

	$effect(() => {
		const target = element?.closest('.outliner-item-content');
		if (!target || !isPresetNode(node)) return;
		return observePresetPreview(target, { preview, kind: 'preset', uuid: node.uuid, hover: true })
			.destroy;
	});

	$effect(() => {
		const owner = session;
		const preset = node.uuid;
		const generation = owner?.projectGeneration ?? null;
		void owner?.currentHistoryStateId;
		void loadCount;
		if (!owner || !isPresetNode(node)) return;
		let disposed = false;
		let timer: ReturnType<typeof setTimeout>;
		progress = null;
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
		if (loadCount || owner.selectedNodeId === node.node_id) void read();
		return () => {
			disposed = true;
			clearTimeout(timer);
		};
	});

	async function load(event: MouseEvent) {
		event.stopPropagation();
		const owner = session;
		if (!owner || pending) return;
		const generation = owner.projectGeneration;
		pending = true;
		try {
			const result = await editPreset(owner, {
				kind: 'recall',
				preset: node.uuid,
				mode: 'timed',
				scope: { kind: 'all' }
			});
			if (!currentPresetProject(owner, generation)) return;
			if (result.kind === 'recalled')
				for (const warning of result.warnings)
					owner.appendUiLogRecord('warning', 'preset', warning);
			loadCount += 1;
		} catch (error) {
			if (currentPresetProject(owner, generation))
				owner.appendUiLogRecord('error', 'preset', String(error));
		} finally {
			pending = false;
		}
	}
</script>

{#if isPresetNode(node)}
	<span class="preset-row-preview" bind:this={element}>
		{#if row}<PresetPreviewValue {row} />{/if}
		{#if progress !== null}<progress max="1" value={progress} aria-label="Transition progress"
			></progress
			>{/if}
		<button
			type="button"
			aria-label="Load {node.meta.label}"
			title="Load preset"
			disabled={pending || session?.status !== 'connected'}
			onpointerdown={(event) => event.stopPropagation()}
			onclick={load}><img src={playIcon} alt="" /></button>
	</span>
{/if}

<style>
	.preset-row-preview {
		display: flex;
		align-items: center;
		gap: 0.25rem;
		min-width: 0;
		max-width: 12rem;
	}
	button {
		border: 0;
		background: transparent;
		padding: 0.2rem;
		cursor: pointer;
		display: grid;
		place-items: center;
	}
	img {
		width: 0.8rem;
		height: 0.8rem;
	}
	progress {
		width: 2rem;
	}
</style>
