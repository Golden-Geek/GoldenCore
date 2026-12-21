<script lang="ts">
	import { onDestroy } from 'svelte';
	import { on } from 'svelte/events';
	import MarkerLane from './MarkerLane.svelte';
	import {
		frameTime,
		rulerTicks,
		timeAt,
		overviewView,
		zoomAt,
		pixelAlignedOffset,
		pixelAlignedWidth,
		type TimeView
	} from './navigation';
	let {
		view,
		duration,
		fps,
		position,
		cues = [],
		ripple,
		onview,
		onseek,
		oncue,
		oncreatecue,
		onmovecue,
		onmovecuegesture,
		onrenamecue,
		onremovecue,
		snap
	}: {
		view: TimeView;
		duration: number;
		fps: number;
		position: number;
		ripple?: boolean;
		cues?: readonly {
			id: string;
			time: number;
			label: string;
			renameable?: boolean;
			action?: 'Pause' | 'Jump';
			target?: string;
		}[];
		onview: (view: TimeView) => void;
		onseek: (time: number, phase: 'drag' | 'commit' | 'cancel') => void;
		oncue?: (id: string) => void;
		oncreatecue?: (time: number) => void;
		onmovecue?: (id: string, time: number, flagY?: number, ripple?: boolean) => void;
		onmovecuegesture?: (
			id: string,
			phase: 'drag' | 'commit' | 'cancel',
			time: number,
			flagY?: number,
			ripple?: boolean
		) => void;
		onrenamecue?: (id: string, value: string) => void;
		onremovecue?: (id: string) => void;
		snap?: (time: number, id: string) => number;
	} = $props();
	let width = $state(0);
	let pixelRatio = $state(1);
	let drag: {
		mode: 'view' | 'time';
		range: boolean;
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
	let selection = $state<{ mode: 'view' | 'time'; left: number; width: number } | null>(null);
	let animation = 0;
	let destination: TimeView | null = null;
	const stopAnimation = () => {
		cancelAnimationFrame(animation);
		destination = null;
	};
	onDestroy(() => {
		if (typeof cancelAnimationFrame === 'function') stopAnimation();
	});
	function animateTo(target: TimeView) {
		stopAnimation();
		if (matchMedia('(prefers-reduced-motion: reduce)').matches) {
			onview(target);
			return;
		}
		destination = target;
		const original = { ...view };
		const start = performance.now();
		function move(now: number) {
			const t = Math.min(1, (now - start) / 180);
			const weight = 1 - (1 - t) ** 3;
			onview(
				t === 1
					? target
					: {
							start: original.start + (target.start - original.start) * weight,
							end: original.end + (target.end - original.end) * weight
						}
			);
			if (t < 1) animation = requestAnimationFrame(move);
			else destination = null;
		}
		animation = requestAnimationFrame(move);
	}
	const reset = () => animateTo({ start: 0, end: duration });
	const minuteSpacing = $derived((60000 * width) / (view.end - view.start));
	const pinnedMinute = $derived(Math.floor(view.start / 60000));
	const badgeStrength = $derived(Math.min(1, Math.max(0, (minuteSpacing - 50) / 115)));
	const frameWidth = $derived(((1000 / fps) * width) / (view.end - view.start));
	function wheelNavigation(element: HTMLElement, overview: boolean) {
		const remove = on(
			element,
			'wheel',
			(event) => {
				event.preventDefault();
				if (drag) return;
				const bounds = element.getBoundingClientRect();
				if (!bounds.width) return;
				const unit = event.deltaMode === 1 ? 16 : event.deltaMode === 2 ? bounds.width : 1;
				const requested = destination ?? view;
				const span = requested.end - requested.start;
				if (event.shiftKey || Math.abs(event.deltaX) > Math.abs(event.deltaY)) {
					const delta = (event.deltaX || event.deltaY) * unit;
					animateTo(
						overviewView(
							requested,
							requested.start,
							(delta * span) / bounds.width,
							1,
							duration,
							fps
						)
					);
					return;
				}
				const pointer = Math.max(0, Math.min(1, (event.clientX - bounds.left) / bounds.width));
				const fraction = overview
					? Math.max(0, Math.min(1, (pointer * duration - requested.start) / span))
					: pointer;
				animateTo(zoomAt(requested, fraction, 2 ** ((event.deltaY * unit) / 300), duration, fps));
			},
			{ passive: false }
		);
		return { destroy: remove };
	}
	function begin(event: PointerEvent, mode: 'view' | 'time') {
		if ((event.button !== 0 && event.button !== 2) || drag) return;
		stopAnimation();
		if (event.button === 2) event.preventDefault();
		const element = event.currentTarget as HTMLElement;
		const bounds = element.getBoundingClientRect();
		if (!bounds.width) return;
		element.setPointerCapture(event.pointerId);
		drag = {
			mode,
			range: event.button === 2,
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
		if (drag.range) {
			const end = Math.max(0, Math.min(1, pointerFraction));
			const left = Math.min(drag.fraction, end);
			const span = Math.abs(drag.fraction - end);
			selection = { mode: drag.mode, left, width: span };
			if (phase === 'commit') {
				const domain = drag.mode === 'view' ? { start: 0, end: duration } : drag.view;
				if (span * drag.width >= 4) {
					const start = Math.max(0, Math.min(duration - 1000 / fps, timeAt(domain, left)));
					animateTo({
						start,
						end: Math.min(duration, Math.max(start + 1000 / fps, timeAt(domain, left + span)))
					});
				} else if (drag.mode === 'view') reset();
				selection = null;
				drag = null;
			}
			return;
		}
		if (drag.mode === 'view') {
			onview(
				overviewView(
					drag.view,
					drag.fraction * duration,
					(pointerFraction - drag.fraction) * duration,
					2 ** ((drag.y - event.clientY) / 90),
					duration,
					fps
				)
			);
		} else {
			onseek(
				Math.max(0, Math.min(duration, frameTime(timeAt(drag.view, pointerFraction), fps))),
				phase
			);
		}
		if (phase === 'commit') drag = null;
	}
	function cancel(event: PointerEvent) {
		if (!drag || drag.pointer !== event.pointerId) return;
		if (drag.range) selection = null;
		else if (drag.mode === 'view') onview(drag.view);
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
		stopAnimation();
		if (event.key === 'Home') {
			onview({ start: 0, end: duration });
			return;
		}
		const pan = event.key === 'ArrowLeft' ? -span / 10 : event.key === 'ArrowRight' ? span / 10 : 0;
		const scale = event.key === 'ArrowUp' ? 0.8 : event.key === 'ArrowDown' ? 1.25 : 1;
		onview(overviewView(view, view.start + span / 2, pan, scale, duration, fps));
	}
</script>

<svelte:window bind:devicePixelRatio={pixelRatio} />

<div class="ruler" bind:clientWidth={width} style:--playhead-width={pixelAlignedWidth(pixelRatio)}>
	<div
		class="overview"
		use:wheelNavigation={true}
		role="slider"
		aria-label="Visible time range"
		aria-valuemin={0}
		aria-valuemax={duration}
		aria-valuenow={view.start}
		aria-valuetext={view.start + ' to ' + view.end + ' milliseconds'}
		title="Scroll to zoom, Shift-scroll to pan, or right-drag to select a range"
		tabindex="0"
		onpointerdown={(e) => begin(e, 'view')}
		onpointermove={(e) => update(e, 'drag')}
		onpointerup={(e) => update(e, 'commit')}
		onpointercancel={cancel}
		onlostpointercapture={cancel}
		oncontextmenu={(event) => event.preventDefault()}
		ondblclick={reset}
		onkeydown={viewKey}>
		<span
			class="window"
			style:left={(100 * view.start) / duration + '%'}
			style:width={(100 * (view.end - view.start)) / duration + '%'}></span>
		<span
			class="overview-needle"
			style:left={pixelAlignedOffset(position / duration, width, pixelRatio)}></span>
		{#if selection?.mode === 'view'}<span
				class="selection"
				style:left={selection.left * 100 + '%'}
				style:width={selection.width * 100 + '%'}></span
			>{/if}
	</div>
	<div
		class="scale"
		use:wheelNavigation={false}
		style:--badge-strength={badgeStrength}
		role="slider"
		aria-label="Sequence playhead"
		title="Drag to scrub, scroll to zoom, Shift-scroll to pan"
		aria-valuenow={position}
		aria-valuemin={0}
		aria-valuemax={duration}
		tabindex="0"
		onpointerdown={(e) => begin(e, 'time')}
		onpointermove={(e) => update(e, 'drag')}
		onpointerup={(e) => update(e, 'commit')}
		onpointercancel={cancel}
		onlostpointercapture={cancel}
		oncontextmenu={(event) => event.preventDefault()}
		onkeydown={key}>
		{#if frameWidth > 2}
			<span
				class="frames"
				style:background-size={2 * frameWidth + 'px 100%'}
				style:background-position-x={-(((view.start * fps) / 1000) % 2) * frameWidth + 'px'}
				style:opacity={Math.min(0.3, (frameWidth - 2) / 10)}></span>
		{/if}
		{#each ticks as tick (tick.time)}
			{#if tick.time !== pinnedMinute * 60000}
				<span
					class="tick"
					class:major={tick.major}
					class:frame-tick={!tick.major && tick.time % 1000 !== 0}
					style:left={percent(tick.time) + '%'}
					style:opacity={tick.opacity}>
					<span class:minute-label={tick.major} class="tick-label">{tick.label}</span>
				</span>
			{/if}
		{/each}
		<span class="minute minute-label">{pinnedMinute}&#8242;</span>
		<span
			class="needle"
			style:left={pixelAlignedOffset(
				(position - view.start) / (view.end - view.start),
				width,
				pixelRatio
			)}></span>
		{#if selection?.mode === 'time'}<span
				class="selection"
				style:left={selection.left * 100 + '%'}
				style:width={selection.width * 100 + '%'}></span
			>{/if}
	</div>
	<MarkerLane
		label="Cue bar"
		{ripple}
		markers={cues}
		{view}
		{position}
		{fps}
		{snap}
		oncreate={oncreatecue}
		onmove={onmovecue}
		onmovegesture={onmovecuegesture}
		onrename={onrenamecue}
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
		border-radius: 6px;
		user-select: none;
	}
	.tick,
	.minute {
		position: absolute;
		pointer-events: none;
		font-family: inherit;
		font-variant-numeric: tabular-nums;
		white-space: nowrap;
	}
	.tick {
		inset-block: 0;
		width: 0;
		color: #abb0b5;
		font-size: 10px;
		line-height: 12px;
	}
	.tick::before {
		content: '';
		position: absolute;
		bottom: 0;
		width: 1px;
		height: 7px;
		background-color: #828b963f;
	}
	.tick-label {
		position: absolute;
		left: 4px;
		bottom: 3px;
	}
	.frame-tick {
		color: #949ba2;
		font-size: 9px;
	}
	.frame-tick::before {
		height: 4px;
	}
	.major::before {
		height: calc(40% + var(--badge-strength) * 60%);
		background: linear-gradient(to top, #9aa8b64d, #9aa8b617);
	}
	.minute-label {
		font-size: 11px;
		line-height: 15px;
		font-weight: 600;
		letter-spacing: 0.015em;
		padding-inline: 5px;
		border-radius: 3px;
		color: rgb(214 220 225 / calc(0.72 + 0.28 * var(--badge-strength)));
		background: rgb(69 78 87 / var(--badge-strength));
		box-shadow: inset 0 0 0 1px rgb(172 190 205 / calc(0.18 * var(--badge-strength)));
	}
	.major .tick-label,
	.minute {
		top: 2px;
		left: 2px;
		bottom: auto;
	}
	.minute {
		--badge-strength: 1;
		z-index: 1;
	}
	.needle {
		pointer-events: none;
		position: absolute;
		top: 0;
		bottom: 0;
		width: var(--playhead-width);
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
		border-radius: 5px;
		background: #4896b344;
		pointer-events: none;
	}
	.overview-needle {
		position: absolute;
		inset-block: 2px;
		width: var(--playhead-width);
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
		border-radius: 6px;
	}
	.frames,
	.selection {
		position: absolute;
		inset-block: 0;
		pointer-events: none;
	}
	.frames {
		inset-inline: 0;
		background-image: linear-gradient(90deg, #7773 50%, #aaa4 50%);
	}
	.selection {
		background: #4cc98144;
		border: 1px solid #78db9d;
		box-sizing: border-box;
		border-radius: 4px;
	}
</style>
