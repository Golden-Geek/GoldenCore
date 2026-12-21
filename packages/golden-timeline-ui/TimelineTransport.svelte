<script lang="ts">
	import TransportTime from './TransportTime.svelte';
	let {
		position,
		duration,
		fps,
		playing,
		looping,
		magnet,
		magnetIcon,
		ripple = false,
		onripple,
		onseek,
		onduration,
		ondurationedit,
		onaction
	}: {
		position: number;
		duration: number;
		fps: number;
		playing: boolean;
		looping: boolean;
		magnet: boolean;
		magnetIcon?: string;
		ripple?: boolean;
		onripple?: (enabled: boolean) => void;
		onseek: (value: number, phase: 'drag' | 'commit' | 'cancel') => void;
		onduration?: (value: number) => void;
		ondurationedit?: (value: number, phase: 'drag' | 'commit' | 'cancel') => void;
		onaction: (action: 'previous' | 'play' | 'pause' | 'stop' | 'next' | 'loop' | 'magnet') => void;
	} = $props();
	const controls = $derived([
		{ id: 'previous', title: 'Previous cue', path: 'M4 5h3v14H4zm16 0L8 12l12 7z' },
		{
			id: playing ? 'pause' : 'play',
			title: playing ? 'Pause' : 'Play',
			path: playing ? 'M6 5h4v14H6zm8 0h4v14h-4z' : 'M6 4l13 8-13 8Z'
		},
		{ id: 'stop', title: 'Stop', path: 'M5 5h14v14H5Z' },
		{ id: 'next', title: 'Next cue', path: 'M17 5h3v14h-3zM4 5l12 7-12 7z' },
		{
			id: 'loop',
			title: 'Loop',
			path: 'M17 2l5 5-5 5V9H7a2 2 0 0 0-2 2v1H2v-1a5 5 0 0 1 5-5h10zM7 22l-5-5 5-5v3h10a2 2 0 0 0 2-2v-1h3v1a5 5 0 0 1-5 5H7z'
		},
		{
			id: 'magnet',
			title: 'Magnet',
			path: 'M4 3h5v5H4zm11 0h5v5h-5zM4 9h5v4a3 3 0 0 0 6 0V9h5v4a8 8 0 0 1-16 0z'
		}
	] as const);
</script>

<div class="transport" role="group" aria-label="Sequence transport">
	<div class="clock">
		<TransportTime
			label="Current time"
			value={position}
			{fps}
			max={duration}
			primary
			previewOnPress
			onchange={onseek} />
		<span aria-label="Current frame" title="Current frame"
			>f {Math.round((position * fps) / 1000)}</span>
	</div>
	<div class="detail">
		<TransportTime
			label="Total time"
			value={duration}
			{fps}
			min={1000 / fps}
			max={9e12}
			onchange={(time, phase) => {
				if (ondurationedit) ondurationedit(time, phase);
				else if (phase === 'commit') onduration?.(time);
			}} />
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
				{#if control.id === 'magnet' && magnetIcon}<img src={magnetIcon} alt="" />
				{:else}<svg viewBox="0 0 24 24" aria-hidden="true"><path d={control.path} /></svg>{/if}
			</button>
		{/each}
		{#if onripple}
			<button
				aria-label="Ripple cues"
				aria-pressed={ripple}
				title="Ripple cues and sequence end. Hold Alt when starting a drag to invert."
				onclick={() => onripple?.(!ripple)}>
				<svg viewBox="0 0 24 24" aria-hidden="true">
					<path d="M2 3h3v18H2zM7 10h8V5l8 7-8 7v-5H7z" />
				</svg>
			</button>
		{/if}
	</div>
</div>

<style>
	.transport {
		container-type: inline-size;
		display: grid;
		gap: 2px;
		min-width: 0;
		font-variant-numeric: tabular-nums;
	}
	.clock {
		display: grid;
		grid-template-columns: minmax(0, max-content) minmax(0, 1fr);
		align-items: center;
		gap: 5px;
	}
	.clock span {
		justify-self: end;
		white-space: nowrap;
		font-size: 11px;
		color: #abb0b5;
	}
	.detail {
		display: flex;
		align-items: center;
		font-size: 12px;
		opacity: 0.75;
	}
	.controls {
		display: flex;
		align-items: center;
		gap: 1px;
	}
	button {
		min-width: 0;
		display: grid;
		place-items: center;
		background: transparent;
		color: inherit;
		border: 0;
		border-radius: 7px;
		width: 26px;
		height: 26px;
		padding: 4px;
		cursor: pointer;
	}
	button:hover,
	button[aria-pressed='true'] {
		background: #8884;
	}
	button[aria-pressed='true'] {
		color: var(--accent-color, #e4ab59);
	}
	button[aria-pressed='false'] img {
		filter: grayscale(1);
	}
	svg,
	img {
		width: 100%;
		height: 100%;
		fill: currentColor;
		object-fit: contain;
	}
</style>
