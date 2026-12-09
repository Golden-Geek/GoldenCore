<script lang="ts">
	import MarkerLane from './MarkerLane.svelte';
	import { rulerTicks, timeAt, overviewView, type TimeView } from './navigation';
	let {
		view,
		duration,
		fps,
		position,
		cues = [],
		onview,
		onseek,
		oncue,
		oncreatecue,
		onmovecue,
		onremovecue,
		snap
	}: {
		view: TimeView;
		duration: number;
		fps: number;
		position: number;
		cues?: readonly { id: string; time: number; label: string }[];
		onview: (view: TimeView) => void;
		onseek: (time: number, phase: 'drag' | 'commit' | 'cancel') => void;
		oncue?: (id: string) => void;
		oncreatecue?: (time: number) => void;
		onmovecue?: (id: string, time: number) => void;
		onremovecue?: (id: string) => void;
		snap?: (time: number, id: string) => number;
	} = $props();
	let width = $state(0);
	let drag: {
		mode: 'view' | 'time';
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
	function begin(event: PointerEvent, mode: 'view' | 'time') {
		if (event.button !== 0 || drag) return;
		const element = event.currentTarget as HTMLElement;
		const bounds = element.getBoundingClientRect();
		if (!bounds.width) return;
		element.setPointerCapture(event.pointerId);
		drag = {
			mode,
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
		const pointerFraction = (event.clientX - drag.left) / drag.width;
		if (drag.mode === 'view') {
			onview(
				overviewView(
					drag.view,
					drag.fraction * duration,
					(pointerFraction - drag.fraction) * duration,
					2 ** ((event.clientY - drag.y) / 90),
					duration,
					fps
				)
			);
		} else {
			onseek(Math.max(0, Math.min(duration, timeAt(drag.view, pointerFraction))), phase);
		}
		if (phase === 'commit') drag = null;
	}
	function cancel(event: PointerEvent) {
		if (!drag || drag.pointer !== event.pointerId) return;
		if (drag.mode === 'view') onview(drag.view);
		else onseek(drag.position, 'cancel');
		drag = null;
	}
	function key(event: KeyboardEvent) {
		const direction = event.key === 'ArrowRight' ? 1 : event.key === 'ArrowLeft' ? -1 : 0;
		if (!direction) return;
		event.preventDefault();
		onseek(Math.max(0, Math.min(duration, position + (direction * 1000) / fps)), 'commit');
	}
	function viewKey(event: KeyboardEvent) {
		const span = view.end - view.start;
		if (!['ArrowLeft', 'ArrowRight', 'ArrowUp', 'ArrowDown', 'Home'].includes(event.key)) return;
		event.preventDefault();
		if (event.key === 'Home') {
			onview({ start: 0, end: duration });
			return;
		}
		const pan = event.key === 'ArrowLeft' ? -span / 10 : event.key === 'ArrowRight' ? span / 10 : 0;
		const scale = event.key === 'ArrowUp' ? 0.8 : event.key === 'ArrowDown' ? 1.25 : 1;
		onview(overviewView(view, view.start + span / 2, pan, scale, duration, fps));
	}
</script>

<div class="ruler" bind:clientWidth={width}>
	<div
		class="overview"
		role="slider"
		aria-label="Visible time range"
		aria-valuemin={0}
		aria-valuemax={duration}
		aria-valuenow={view.start}
		aria-valuetext={view.start + ' to ' + view.end + ' milliseconds'}
		title="Drag horizontally to pan or vertically to zoom"
		tabindex="0"
		onpointerdown={(e) => begin(e, 'view')}
		onpointermove={(e) => update(e, 'drag')}
		onpointerup={(e) => update(e, 'commit')}
		onpointercancel={cancel}
		onlostpointercapture={cancel}
		onkeydown={viewKey}>
		<span
			class="window"
			style:left={(100 * view.start) / duration + '%'}
			style:width={(100 * (view.end - view.start)) / duration + '%'}></span>
		<span class="overview-needle" style:left={(100 * position) / duration + '%'}></span>
	</div>
	<div
		class="scale"
		role="slider"
		aria-label="Sequence playhead"
		title="Drag to scrub"
		aria-valuenow={position}
		aria-valuemin={0}
		aria-valuemax={duration}
		tabindex="0"
		onpointerdown={(e) => begin(e, 'time')}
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
	<MarkerLane
		label="Cue bar"
		markers={cues}
		{view}
		{position}
		{fps}
		{snap}
		oncreate={oncreatecue}
		onmove={onmovecue}
		onremove={onremovecue}
		onselect={oncue} />
</div>

<style>
	.ruler {
		display: grid;
		height: 100%;
		grid-template-rows: minmax(18px, 1fr) minmax(27px, 1.4fr) minmax(19px, 1fr);
		position: relative;
		overflow: hidden;
		background: var(--panel-bg, #242629);
		color: inherit;
	}
	.overview {
		background: #8881;
		position: relative;
		cursor: grab;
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
	.overview:active {
		cursor: grabbing;
	}
	.window {
		position: absolute;
		inset-block: 2px;
		box-sizing: border-box;
		min-width: 1px;
		border: 1px solid #61bddc;
		border-radius: 2px;
		background: #4896b344;
		pointer-events: none;
	}
	.overview-needle {
		position: absolute;
		inset-block: 2px;
		width: 1px;
		background: var(--accent-color, #e4ab59);
		pointer-events: none;
	}
	.scale {
		cursor: ew-resize;
		touch-action: none;
		position: relative;
		overflow: hidden;
		user-select: none;
		border-block: 1px solid #8884;
	}
</style>
