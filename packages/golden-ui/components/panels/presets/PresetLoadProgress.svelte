<script lang="ts">
	import { appState } from '../../../store/workbench.svelte';
	import { presetLoadProgress } from './preset-load-progress.svelte';

	let { preset, outliner = false }: { preset: string; outliner?: boolean } = $props();
	const session = $derived(appState.session);
	const progress = $derived(session && presetLoadProgress(session));
	const sample = $derived(progress?.get(preset));
	$effect(() => (outliner ? progress?.observe() : undefined));
	const latest = $derived(session?.lastLoadedPreset === preset);
</script>

{#if sample}
	{#key sample.generation}
		<span
			class="load-progress"
			class:latest
			class:outliner
			role="progressbar"
			aria-label="Transition progress"
			aria-valuemin="0"
			aria-valuemax="100"
			aria-valuenow={Math.round(sample.elapsedFraction * 100)}>
			<span class="fill" style:--fraction={sample.elapsedFraction}></span>
		</span>
	{/key}
{/if}

<style>
	.load-progress {
		position: absolute;
		z-index: 1;
		inset-inline: 0.4rem;
		inset-block-end: 0.12rem;
		block-size: 0.16rem;
		border-radius: 999px;
		overflow: hidden;
		pointer-events: none;
		background: var(--gc-color-slider-bg);
		--load-color: #75bafe;
	}
	.load-progress.latest {
		--load-color: var(--gc-color-accent);
	}
	.fill {
		display: block;
		inline-size: 100%;
		block-size: 100%;
		border-radius: inherit;
		background: var(--load-color);
		transform: scaleX(var(--fraction));
		transform-origin: left center;
		transition: transform 110ms linear;
	}
	.outliner {
		z-index: -1;
		inset: 0.1rem 0.22rem;
		block-size: auto;
		border-radius: 0.26rem;
		background: transparent;
		box-shadow: inset 0 -0.24rem color-mix(in srgb, var(--load-color) 25%, transparent);
	}
	.outliner .fill {
		background: color-mix(in srgb, var(--load-color) 20%, transparent);
		box-shadow: inset 0 -0.24rem var(--load-color);
	}
	@media (prefers-reduced-motion: reduce) {
		.fill {
			transition: none;
		}
	}
</style>
