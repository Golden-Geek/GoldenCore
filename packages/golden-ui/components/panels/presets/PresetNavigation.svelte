<script lang="ts">
	import { appState } from '../../../store/workbench.svelte';
	import playIcon from '../../../style/icons/play.svg';
	import stepIcon from '../../../style/icons/preset/step.svg';
	import type { UiNodeDto } from '../../../types';
	import TriggerEditor from '../inspector/parameters/TriggerEditor.svelte';
	import { presetChildren } from './preset-model';

	let { manager }: { manager: UiNodeDto } = $props();
	const session = $derived(appState.session);
	const children = $derived(presetChildren(session?.graph.state ?? null, manager));
	const steps = [
		{ declaration: 'previous_preset', icon: playIcon, previous: true },
		{ declaration: 'next_preset', icon: playIcon, previous: false },
		{ declaration: 'previous_sibling_preset', icon: stepIcon, previous: true },
		{ declaration: 'next_sibling_preset', icon: stepIcon, previous: false }
	];
</script>

<div class="navigation" role="group" aria-label="Preset navigation">
	{#each steps as step (step.declaration)}
		{@const trigger = children.find((child) => child.decl_id === step.declaration)}
		{#if trigger}
			<span class="step" class:previous={step.previous}>
				<TriggerEditor
					node={trigger}
					layoutMode="widget"
					iconOnly
					iconSrc={step.icon}
					accessibleLabel={trigger.meta.label} />
			</span>
		{/if}
	{/each}
</div>

<style>
	.navigation {
		display: flex;
		align-items: center;
		gap: 0.15rem;
	}
	.step {
		inline-size: 1.55rem;
		block-size: 1.5rem;
	}
	.step:nth-child(3) {
		margin-inline-start: 0.25rem;
	}
	.step.previous :global(.trigger-glyph) {
		transform: scaleX(-1);
	}
</style>
