<script lang="ts">
	import type { Snippet } from 'svelte';
	import { canvasNavigationCommand } from '../canvas-shortcuts';
	let {
		zoom,
		minZoom = 0.1,
		maxZoom = 8,
		frame,
		home,
		setZoom,
		canFrame = true,
		disabled = false,
		label = 'View navigation',
		frameLabel = 'Frame selection',
		homeLabel = 'Home view',
		height = $bindable(0),
		navigation,
		actions
	}: {
		zoom?: number;
		minZoom?: number;
		maxZoom?: number;
		frame(): void;
		home(): void;
		setZoom?(value: number): void;
		canFrame?: boolean;
		disabled?: boolean;
		label?: string;
		frameLabel?: string;
		homeLabel?: string;
		height?: number;
		navigation?: Snippet;
		actions?: Snippet;
	} = $props();
</script>

<div
	bind:offsetHeight={height}
	class="canvas-toolbar toolbar navigation"
	data-native-preview-input-exclude
	role="toolbar"
	tabindex="-1"
	aria-label={label}
	onpointerdown={(event) => event.stopPropagation()}
	onkeydown={(event) => {
		event.stopPropagation();
		if (disabled || event.target instanceof HTMLInputElement) return;
		const command = canvasNavigationCommand(event);
		if (command === 'home') home();
		else if (command === 'frame' && canFrame) frame();
		else if (command === 'zoom-in' && zoom != null && setZoom)
			setZoom(Math.min(maxZoom, zoom * 1.2));
		else if (command === 'zoom-out' && zoom != null && setZoom)
			setZoom(Math.max(minZoom, zoom / 1.2));
		else return;
		event.preventDefault();
	}}>
	<div class="toolbar-section">
		<button
			type="button"
			class="navigation-icon"
			aria-label={frameLabel}
			title="Frame selection (F)"
			disabled={disabled || !canFrame}
			onclick={frame}>
			<svg viewBox="0 0 24 24" aria-hidden="true">
				<path d="M9 3H3v6M15 3h6v6M3 15v6h6M21 15v6h-6M8 8h8v8H8z" />
			</svg>
		</button>
		<button
			type="button"
			class="navigation-icon"
			aria-label={homeLabel}
			title="Home (H / Home)"
			{disabled}
			onclick={home}>
			<svg viewBox="0 0 24 24" aria-hidden="true">
				<path d="m3 11 9-8 9 8M6 9v12h12V9M10 21v-7h4v7" />
			</svg>
		</button>
		{#if navigation}{@render navigation()}{/if}
	</div>
	{#if zoom != null && setZoom}<div class="toolbar-section zoom-control">
			<button
				type="button"
				aria-label="Zoom out"
				title="Zoom out (-)"
				{disabled}
				onclick={() => setZoom(Math.max(minZoom, zoom / 1.2))}>−</button>
			<input
				class="zoom-slider"
				type="range"
				min={minZoom * 100}
				max={maxZoom * 100}
				step="any"
				value={zoom * 100}
				aria-label="Zoom"
				title="Zoom"
				{disabled}
				oninput={(event) => setZoom(Number(event.currentTarget.value) / 100)} />
			<button
				type="button"
				class="zoom-reset"
				aria-label="Reset zoom to 100%"
				title="Reset zoom to 100%"
				{disabled}
				onclick={() => setZoom(1)}
				><output aria-label="View zoom" data-zoom={zoom}>{Math.round(zoom * 100)}%</output></button>
			<button
				type="button"
				aria-label="Zoom in"
				title="Zoom in (+)"
				{disabled}
				onclick={() => setZoom(Math.min(maxZoom, zoom * 1.2))}>+</button>
		</div>{/if}
	{#if actions}<div class="toolbar-section">{@render actions()}</div>{/if}
</div>

<style>
	.canvas-toolbar {
		--view-bg: var(--ga-bg, var(--gc-color-panel, #252525));
		--view-outline: var(--ga-outline, var(--gc-color-text, #ddd));
		--view-selection: var(--ga-selection, var(--gc-color-focus, #a3bfff));
		position: absolute;
		inset-block-start: 0.5rem;
		inset-inline-start: 50%;
		transform: translateX(-50%);
		z-index: 20;
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		justify-content: center;
		gap: 0.25rem 0.45rem;
		inline-size: max-content;
		max-inline-size: calc(100% - 1rem);
		padding: 0.28rem;
		border: solid 0.06rem color-mix(in srgb, var(--view-outline) 18%, transparent);
		border-radius: 0.5rem;
		background: color-mix(in srgb, var(--view-bg) 92%, transparent);
		color: var(--gc-color-text, inherit);
		backdrop-filter: blur(0.5rem);
		box-shadow:
			0 0.125rem 0.3rem rgb(0 0 0 / 16%),
			0 0.45rem 1.15rem rgb(0 0 0 / 26%);
		box-sizing: border-box;
	}
	.toolbar-section {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		justify-content: center;
		gap: 0.25rem;
		max-inline-size: 100%;
	}
	.toolbar-section:empty {
		display: none;
	}
	.canvas-toolbar :global(button:not(.gc-icon-button)) {
		flex: none;
		min-block-size: 1.65rem;
		padding: 0.25rem 0.5rem;
		border: 0;
		border-radius: 0.35rem;
		background: color-mix(in srgb, var(--view-outline) 18%, transparent);
		color: inherit;
		font: inherit;
		font-size: 0.67rem;
		cursor: pointer;
	}
	.canvas-toolbar :global(button:not(.gc-icon-button):hover) {
		background: color-mix(in srgb, var(--view-selection) 28%, transparent);
	}
	.canvas-toolbar :global(button:disabled) {
		opacity: 0.4;
		cursor: default;
	}
	.canvas-toolbar button.navigation-icon {
		display: inline-grid;
		place-items: center;
		inline-size: 1.65rem;
		block-size: 1.65rem;
		padding: 0.23rem;
		background: transparent;
	}
	.canvas-toolbar button.navigation-icon:hover:not(:disabled) {
		background: var(--gc-control-hover-background, #ffffff18);
	}
	.navigation-icon svg {
		inline-size: 100%;
		block-size: 100%;
		fill: none;
		stroke: currentColor;
		stroke-width: 1.5;
		stroke-linecap: round;
		stroke-linejoin: round;
	}
	.zoom-slider {
		inline-size: 4.8rem;
		block-size: 0.16rem;
		margin: 0;
		accent-color: var(--view-outline);
	}
	.zoom-reset {
		min-inline-size: 3.15rem;
		font-variant-numeric: tabular-nums;
	}
	@media (max-width: 34rem) {
		.zoom-slider {
			inline-size: 3rem;
		}
	}
</style>
