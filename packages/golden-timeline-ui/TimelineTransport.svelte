<script lang="ts">
	import { displayTime } from './navigation';
	let {
		position,
		duration,
		fps,
		playing,
		looping,
		magnet,
		onaction
	}: {
		position: number;
		duration: number;
		fps: number;
		playing: boolean;
		looping: boolean;
		magnet: boolean;
		onaction: (action: 'previous' | 'play' | 'pause' | 'stop' | 'next' | 'loop' | 'magnet') => void;
	} = $props();
	const controls = $derived([
		{ id: 'previous', title: 'Previous cue', path: 'M5 4v16 M19 4 8 12l11 8Z' },
		{
			id: playing ? 'pause' : 'play',
			title: playing ? 'Pause' : 'Play',
			path: playing ? 'M8 4v16 M16 4v16' : 'M6 4l13 8-13 8Z'
		},
		{ id: 'stop', title: 'Stop', path: 'M5 5h14v14H5Z' },
		{ id: 'next', title: 'Next cue', path: 'M19 4v16 M5 4l11 8-11 8Z' },
		{
			id: 'loop',
			title: 'Loop',
			path: 'M3 11V9a3 3 0 0 1 3-3h14m-4-4 4 4-4 4 M21 13v2a3 3 0 0 1-3 3H4m4 4-4-4 4-4'
		},
		{
			id: 'magnet',
			title: 'Magnet',
			path: 'M4 3v10a8 8 0 0 0 16 0V3h-5v10a3 3 0 0 1-6 0V3Z M4 8h5m6 0h5'
		}
	] as const);
</script>

<div class="transport" role="group" aria-label="Sequence transport">
	<output aria-label="Current time">{displayTime(position)}</output>
	<div class="detail">
		<span aria-label="Current frame">f {Math.round((position * fps) / 1000)}</span>
		<span aria-label="Total time">/ {displayTime(duration)}</span>
	</div>
	<div class="controls">
		{#each controls as control}
			<button
				aria-label={control.title}
				title={control.title}
				aria-pressed={control.id === 'loop'
					? looping
					: control.id === 'magnet'
						? magnet
						: undefined}
				onclick={() => onaction(control.id)}>
				<svg viewBox="0 0 24 24" aria-hidden="true"><path d={control.path} /></svg>
			</button>
		{/each}
	</div>
</div>

<style>
	.transport {
		display: grid;
		gap: 2px;
		min-width: 0;
		font-variant-numeric: tabular-nums;
	}
	output {
		font-size: clamp(20px, 1.55vw, 28px);
		line-height: 1.04;
		font-weight: 650;
		white-space: nowrap;
	}
	.detail {
		display: flex;
		gap: 6px;
		align-items: center;
		font-size: 10px;
		opacity: 0.75;
	}
	.controls {
		display: flex;
		align-items: center;
		gap: 1px;
	}
	button {
		display: grid;
		place-items: center;
		background: transparent;
		color: inherit;
		border: 0;
		border-radius: 3px;
		width: 20px;
		height: 20px;
		padding: 3px;
		cursor: pointer;
	}
	button:hover,
	button[aria-pressed='true'] {
		background: #8884;
	}
	button[aria-pressed='true'] {
		color: var(--accent-color, #e4ab59);
	}
	svg {
		width: 100%;
		height: 100%;
		fill: none;
		stroke: currentColor;
		stroke-width: 2;
		stroke-linejoin: round;
		stroke-linecap: round;
	}
</style>
