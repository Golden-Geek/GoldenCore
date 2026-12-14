<script lang="ts">
	import { appState } from '../../../store/workbench.svelte';
	import { presetLoadProgress } from './preset-load-progress.svelte';

	let { preset }: { preset: string } = $props();
	const session = $derived(appState.session);
	const sample = $derived(session && presetLoadProgress(session).get(preset));
	const latest = $derived(session?.lastLoadedPreset === preset);
</script>

{#if sample}
	{#key sample.generation}
		<span
			class="load-progress"
			class:latest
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
	@media (prefers-reduced-motion: reduce) {
		.fill {
			transition: none;
		}
	}
</style>
