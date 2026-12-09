<script lang="ts">
	import { rulerTicks, timeAt, zoomAt, type TimeView } from './navigation';
	let {
		view,
		duration,
		fps,
		position,
		cues = [],
		onview,
		onseek,
		oncue
	}: {
		view: TimeView;
		duration: number;
		fps: number;
		position: number;
		cues?: readonly { id: string; time: number; label: string }[];
		onview: (view: TimeView) => void;
		onseek: (time: number, phase: 'drag' | 'commit' | 'cancel') => void;
		oncue?: (id: string) => void;
	} = $props();
	let width = $state(0);
	let drag: {
		pointer: number;
		left: number;
		width: number;
		fraction: number;
		y: number;
		view: TimeView;
		position: number;
	} | null = null;
	let ticks = $derived(rulerTicks(view, width, fps));
	const percent = (time: number) => (100 * (time - view.start)) / (view.end - view.start);
	function begin(event: PointerEvent) {
		if (event.button !== 0 || drag) return;
		const element = event.currentTarget as HTMLElement;
		const bounds = element.getBoundingClientRect();
		if (!bounds.width) return;
		element.setPointerCapture(event.pointerId);
		drag = {
			pointer: event.pointerId,
			left: bounds.left,
			width: bounds.width,
			fraction: (event.clientX - bounds.left) / bounds.width,
			y: event.clientY,
			view: { ...view },
			position
		};
		update(event, 'drag');
	}
	function update(event: PointerEvent, phase: 'drag' | 'commit') {
		if (!drag || drag.pointer !== event.pointerId) return;
		const next = zoomAt(
			drag.view,
			drag.fraction,
			2 ** ((event.clientY - drag.y) / 90),
			duration,
			fps
		);
		onview(next);
		onseek(
			Math.max(0, Math.min(duration, timeAt(next, (event.clientX - drag.left) / drag.width))),
			phase
		);
		if (phase === 'commit') drag = null;
	}
	function cancel(event: PointerEvent) {
		if (!drag || drag.pointer !== event.pointerId) return;
		onview(drag.view);
		onseek(drag.position, 'cancel');
		drag = null;
	}
	function key(event: KeyboardEvent) {
		const direction = event.key === 'ArrowRight' ? 1 : event.key === 'ArrowLeft' ? -1 : 0;
		if (!direction) return;
		event.preventDefault();
		onseek(Math.max(0, Math.min(duration, position + (direction * 1000) / fps)), 'commit');
	}
</script>

<div class="ruler" bind:clientWidth={width}>
	<div
		class="seek"
		role="slider"
		aria-label="Sequence playhead"
		aria-valuenow={position}
		aria-valuemin={0}
		aria-valuemax={duration}
		tabindex="0"
		onpointerdown={begin}
		onpointermove={(e) => update(e, 'drag')}
		onpointerup={(e) => update(e, 'commit')}
		onpointercancel={cancel}
		onlostpointercapture={cancel}
		onkeydown={key}>
		{#each ticks as tick (tick.time)}
			<span
				class:major={tick.major}
				class="tick"
				style:left={percent(tick.time) + '%'}
				style:opacity={tick.opacity}>{tick.label}</span>
		{/each}
		<span class="minute">{Math.floor(view.start / 60000)}′</span>
		<span class="needle" style:left={percent(position) + '%'}></span>
	</div>
	<div class="cues">
		{#each cues.filter((cue) => cue.time >= view.start && cue.time <= view.end) as cue (cue.id)}
			<button
				title={cue.label}
				style:left={percent(cue.time) + '%'}
				onclick={() => {
					oncue?.(cue.id);
					onseek(cue.time, 'commit');
				}}>{cue.label}</button>
		{/each}
	</div>
</div>

<style>
	.ruler {
		position: relative;
		overflow: hidden;
		background: var(--panel-bg, #242629);
		color: inherit;
	}
	.seek {
		height: 26px;
		position: relative;
		cursor: ew-resize;
		touch-action: none;
		user-select: none;
	}
	.tick,
	.minute {
		position: absolute;
		font:
			10px/15px ui-monospace,
			monospace;
	}
	.tick {
		border-left: 1px solid currentColor;
		padding-left: 3px;
		bottom: 0;
	}
	.major {
		height: 22px;
	}
	.minute {
		left: 0;
		top: 0;
		padding: 0 3px;
		background: var(--panel-bg, #242629);
	}
	.needle {
		position: absolute;
		top: 0;
		bottom: 0;
		width: 2px;
		background: var(--accent-color, #e4ab59);
	}
	.cues {
		position: relative;
		height: 18px;
		border-top: 1px solid #8885;
	}
	.cues button {
		position: absolute;
		height: 17px;
		max-width: 9rem;
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
		border: 0;
		border-left: 2px solid currentColor;
		color: inherit;
		background: #8883;
		font: inherit;
		font-size: 11px;
		cursor: pointer;
	}
</style>
