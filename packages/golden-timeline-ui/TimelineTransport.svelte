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
</script>

<div class="transport" role="group" aria-label="Sequence transport">
	<button aria-label="Previous cue" title="Previous cue" onclick={() => onaction('previous')}
		>⏮</button>
	<button
		aria-label={playing ? 'Pause' : 'Play'}
		title={playing ? 'Pause' : 'Play'}
		onclick={() => onaction(playing ? 'pause' : 'play')}>{playing ? '⏸' : '▶'}</button>
	<button aria-label="Stop" title="Stop" onclick={() => onaction('stop')}>■</button>
	<button aria-label="Next cue" title="Next cue" onclick={() => onaction('next')}>⏭</button>
	<output aria-label="Current time">{displayTime(position)}</output>
	<span aria-label="Current frame">f {Math.floor((position * fps) / 1000)}</span>
	<span aria-label="Total time">/ {displayTime(duration)}</span>
	<button aria-pressed={looping} onclick={() => onaction('loop')}>Loop</button>
	<button aria-pressed={magnet} onclick={() => onaction('magnet')}>Magnet</button>
</div>

<style>
	.transport {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: 4px;
		font: inherit;
	}
	output,
	span {
		font-variant-numeric: tabular-nums;
		white-space: nowrap;
	}
	span {
		opacity: 0.75;
		margin-right: 4px;
	}
	button {
		background: transparent;
		color: inherit;
		border: 1px solid transparent;
		border-radius: 3px;
		padding: 3px 6px;
		cursor: pointer;
	}
	button:hover,
	button[aria-pressed='true'] {
		background: #8883;
		border-color: #8885;
	}
</style>
